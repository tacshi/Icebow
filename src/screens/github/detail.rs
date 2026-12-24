//! Pull request and issue detail views, shared status/badge formatting, inline comments and
//! review threads, checks/files tabs, and detail-level GitHub actions (comment, merge, revert,
//! branch deletion, and action-intent sessions).

use crate::i18n::tr;
use crate::i18n::{Tr, tr_args, tr_args_string, tr_string};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    rc::Rc,
    time::Duration,
};

use icebow_proto::{
    Base, BranchLeft, Branching, Call, CheckItem, Chosen, ForgeCapabilities, GitHubComment, GitHubDetail, GitHubKind,
    GitHubLink, IssueDetail, IssueSummary, MergeMethod, Mergeability, OptionKind, ProjectId, PullDetail, PullSummary,
    ReviewDecision, ReviewThread, Saying, SessionId,
};
use nsh_base::{DiffDecoration, DiffSide, EditorPosition, EditorRange};
use nsh_core::{
    element::{Style, StyleRefinement},
    keymap::When,
    prelude::*,
};

use crate::{
    host::{GitHubAct, Host},
    keybindings::{ActionId, CardHandlers, CardPriority, NavZone, current_keybindings, focus_scope},
    stage::Presentation,
    timeline,
    ui::{
        GH_READING, GhCheckLogState, GhDetailTab, GitHubTone, Icon, Ink, NavFocusable, Pick, PickStyle, STRONG, Size,
        SwipeRule, Type, Variant, action_button, button, gh_badge, gh_check_log_row, gh_check_row, gh_comment_card,
        gh_comment_composer, gh_detail_foot, gh_detail_head, gh_detail_tabs, gh_detail_tabs_in_stage,
        gh_file_diff_card, gh_merge_summary, gh_meta_pill, gh_review_thread_card, gh_section_toggle, gh_session_link,
        gh_state, gh_status, gh_status_when, icon, ink, label, pick, swipe_committed, words_rise,
    },
};

use super::{
    markdown::{
        Pictures, display_body, gh_markdown, issue_brainstorm_prompt, issue_work_prompt, pr_carry_on_prompt,
        pr_conflict_prompt, pr_review_prompt,
    },
    state::{
        DetailMode, PrLiveSignal, fetch_detail, pr_live_signal, project_name, project_repo_slug, pull_needs_auto_poll,
        refresh_detail_quietly,
    },
};

const READING: f32 = GH_READING;
const PR_DETAIL_POLL_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailKind {
    None,
    Pull,
    Issue,
}

pub(in crate::screens) fn detail_column(mode: DetailMode, inner: View) -> View {
    match mode {
        DetailMode::Browser(_) => inner.w_full().max_w(px(READING)).self_center().px_5().py_5(),
        DetailMode::Stage(_, ctx) => {
            let full = move || ctx.presentation.get() == Presentation::Full;
            inner
                .w_full()
                .style_when(full, |s| s.max_w(px(READING)).self_center().px_5().py_5())
                .style_when(move || !full(), |s| s.px_4().py_3())
        }
    }
}

pub(in crate::screens) fn stage_detail_title(title: SharedString, of: SharedString) -> View {
    view()
        .gap_0p5()
        .child(label(move || title.clone(), Type::Step).font_weight(STRONG).number_of_lines(2).text_pretty())
        .child(
            (!of.is_empty()).then(|| {
                label(move || of.clone(), Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
            }),
        )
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

/// A word where a list or a pull request would be: on its way, missing, or none.
pub(super) fn quiet(says: impl IntoReactive<SharedString>) -> AnyElement {
    view()
        .flex_1()
        .py_6()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG))
        .into_element()
}

/// A pane with nothing in it yet: a large glyph, a title, a line of help, and, when there is
/// something to do about it, a button.
pub(super) fn empty_state(
    glyph: Icon,
    title: impl IntoReactive<SharedString>,
    hint: impl IntoReactive<SharedString>,
    action: Option<AnyElement>,
) -> AnyElement {
    view()
        .flex_1()
        .px_6()
        .py_6()
        .gap_2()
        .items_center()
        .justify_center()
        .child(view().mb_1().text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, 28.0)))
        .child(label(title, Type::Title).text_center().text_pretty())
        .child(
            label(hint, Type::Meta).text_center().text_pretty().max_w(px(320.0)).text_color(crate::ui::paint::MUTED_FG),
        )
        .child(action.map(|action| view().mt_2().child(action)))
        .into_element()
}

/// Renders a pull request detail, an issue detail, or the loading/retry view while waiting on GitHub.
pub(super) fn item_detail_view(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    kind: GitHubKind,
    number: u64,
    detail: Memo<Option<GitHubDetail>>,
    loading: Memo<bool>,
) -> AnyElement {
    let show_head = !mode.is_stage();
    let detail_kind = computed(move || {
        detail.with(|d| match d {
            Some(GitHubDetail::Pull(_)) => DetailKind::Pull,
            Some(GitHubDetail::Issue(_)) => DetailKind::Issue,
            None => DetailKind::None,
        })
    });
    dynamic(move || match detail_kind.get() {
        DetailKind::Pull => {
            let pull = computed(move || match detail.get() {
                Some(GitHubDetail::Pull(p)) => Some(*p),
                _ => None,
            });
            untracked(|| pull_detail_view(host, mode, project.clone(), number, pull)).into_element()
        }
        DetailKind::Issue => {
            let issue = computed(move || match detail.get() {
                Some(GitHubDetail::Issue(i)) => Some(*i),
                _ => None,
            });
            untracked(|| issue_detail_view(host, mode, project.clone(), number, issue)).into_element()
        }
        DetailKind::None => untracked(|| awaited_item(host, &project, kind, number, loading, show_head)).into_element(),
    })
    .into_element()
}

pub(super) use super::state::check_sort_rank;

pub(super) fn checks_tab_badge(checks: &[CheckItem]) -> Option<(SharedString, GitHubTone)> {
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

fn start_session(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    link: GitHubLink,
    branching: Branching,
    prompt: String,
) {
    let (agent, preferred) = untracked(|| (host.next_agent(), host.preferred()));
    let saying = Saying {
        text: prompt,
        projects: vec![project],
        chosen: preferred,
        agent,
        branching: Some(branching),
        links: vec![link],
        ..Saying::default()
    };
    send_session(host, mode, saying);
}

fn send_session(host: Host, mode: DetailMode, saying: Saying) {
    mode.after_session_open(host);
    mode.desk().show(&host);
    let _ = host.ask(Call::Send(saying));
}

/// Asks GitHub to do `what` with the pull request shown, which stays shown: its buttons wait until
/// GitHub has done it, and then show it as it is, or the one that reverts it.
fn act(host: Host, what: GitHubAct, call: Call) {
    host.github().update(|g| g.asked = Some(what));
    if !host.ask(call) {
        host.github().update(|g| g.asked = None);
        host.say(tr("common.host_did_not_hear"));
    }
}

/// What the pull request shown waits for GitHub to do, if anything.
fn asked(host: Host) -> impl Fn() -> Option<GitHubAct> + Copy {
    move || host.github().with(|g| g.asked)
}

fn pr_link(summary: &PullSummary) -> GitHubLink {
    GitHubLink {
        forge: summary.forge,
        forge_host: summary.forge_host.clone(),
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
        forge: summary.forge,
        forge_host: summary.forge_host.clone(),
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
            g.check_log_errors.insert(key, tr_string("app.github_detail.could_not_reach_the_host_to_load_failure"));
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
            g.pull_files_errors.insert(key, tr_string("app.github_detail.could_not_reach_the_host_to_load_changed"));
        });
    }
}

fn comment_box(host: Host, project: ProjectId, kind: GitHubKind, number: u64, comment_count: Memo<usize>) -> View {
    let draft = signal(String::new());
    let proj = stored(project);
    let asked_now = asked(host);
    let pending_baseline: Stored<Option<usize>> = stored(None);
    effect(move || {
        let is_posting = asked_now() == Some(GitHubAct::Comment);
        let count = comment_count.get();
        if !is_posting
            && let Some(baseline) = pending_baseline.replace(None)
            && count > baseline
        {
            draft.set(String::new());
        }
    });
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
            pending_baseline.replace(Some(comment_count.get_untracked()));
            act(host, GitHubAct::Comment, Call::GitHubComment { project: proj.get(), kind, number, body });
        },
    )
}

fn comments_section(host: Host, now_ms: f64, comments: &[GitHubComment], pictures: &Pictures) -> Option<View> {
    (!comments.is_empty()).then(|| {
        let heading = tr_args("app.github_detail.comments_n", &[("n", &comments.len())]);
        let rows: Vec<View> = comments
            .iter()
            .map(|c| {
                let age = if c.updated_ms > 0 { timeline::brief(now_ms, c.updated_ms) } else { String::new() };
                gh_comment_card(c.author.clone(), age, gh_markdown(host, c.body.trim().to_owned(), pictures))
            })
            .collect();
        view()
            .gap_2()
            .child(
                label(move || heading.clone(), Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG),
            )
            .children(rows)
    })
}

fn review_thread_card(host: Host, now_ms: f64, thread: &ReviewThread, pictures: &Pictures) -> View {
    let entries: Vec<(String, String, View)> = thread
        .entries()
        .into_iter()
        .map(|c| {
            let age = if c.updated_ms > 0 { timeline::brief(now_ms, c.updated_ms) } else { String::new() };
            (c.author, age, gh_markdown(host, c.body.trim().to_owned(), pictures))
        })
        .collect();
    gh_review_thread_card(thread.path.clone(), thread.line, thread.resolved, entries)
}

/// Builds native [`DiffDecoration`] line highlights for GitHub review threads anchored to lines in
/// a changed file. Multiple threads on the same line collapse to a single decoration, preferring
/// `unresolved_bg` if any thread on that line is unresolved.
fn review_thread_decorations(
    file_path: &str,
    file_status: &str,
    threads: &[ReviewThread],
    unresolved_bg: AdaptiveColor,
    resolved_bg: AdaptiveColor,
) -> Vec<DiffDecoration> {
    let side = if file_status == "removed" { DiffSide::Old } else { DiffSide::New };
    let mut by_line: BTreeMap<u32, bool> = BTreeMap::new();
    for thread in threads {
        let Some(line) = thread.line.filter(|&l| l > 0) else {
            continue;
        };
        let has_unresolved = by_line.entry(line).or_insert(false);
        if !thread.resolved {
            *has_unresolved = true;
        }
    }
    by_line
        .into_iter()
        .map(|(line, has_unresolved)| {
            let zero = line - 1;
            let range = EditorRange::new(EditorPosition::new(zero, 0), EditorPosition::new(zero, u32::MAX));
            let bg = if has_unresolved { unresolved_bg } else { resolved_bg };
            let mut dec = DiffDecoration::new(side, range).line_style(Style::from(StyleRefinement::default().bg(bg)));
            if !file_path.is_empty() {
                dec = dec.path(file_path.to_owned());
            }
            dec
        })
        .collect()
}

fn checks_summary_status(checks: &[CheckItem], active: impl Fn() -> bool + Copy + 'static) -> View {
    let total = checks.len();
    let failed = checks.iter().filter(|c| check_sort_rank(c) == 0).count();
    let awaiting = checks.iter().filter(|c| check_sort_rank(c) == 1).count();
    let running = checks.iter().filter(|c| check_sort_rank(c) == 2).count();
    let passed = checks.iter().filter(|c| check_sort_rank(c) == 3).count();
    if failed > 0 {
        let noun = if failed == 1 { tr("app.github_detail.check") } else { tr("app.github_detail.checks_noun") };
        gh_status(
            Icon::Conflict,
            GitHubTone::Danger,
            tr_args_string(
                "app.github_detail.failed_of_total_noun_failed",
                &[("failed", &failed), ("total", &total), ("noun", &noun)],
            ),
            (running > 0).then(|| tr_args("app.github_detail.running_still_running", &[("running", &running)])),
        )
    } else if awaiting > 0 {
        let noun = if awaiting == 1 { tr("app.github_detail.check") } else { tr("app.github_detail.checks_noun") };
        gh_status(
            Icon::Eye,
            GitHubTone::Warning,
            tr_args_string(
                "app.github_detail.awaiting_noun_awaiting_approval",
                &[("awaiting", &awaiting), ("noun", &noun)],
            ),
            None,
        )
    } else if running > 0 {
        let noun = if running == 1 { tr("app.github_detail.check") } else { tr("app.github_detail.checks_noun") };
        gh_status_when(
            Icon::Arc,
            GitHubTone::Warning,
            tr_args_string(
                "app.github_detail.running_of_total_noun_running",
                &[("running", &running), ("total", &total), ("noun", &noun)],
            ),
            None,
            active,
        )
    } else if passed > 0 {
        let noun = if total == 1 { tr("app.github_detail.check") } else { tr("app.github_detail.checks_noun") };
        gh_status(
            Icon::Check,
            GitHubTone::Success,
            tr_args_string("app.github_detail.all_total_noun_passed", &[("total", &total), ("noun", &noun)]),
            None,
        )
    } else {
        let noun = if total == 1 { tr("app.github_detail.check") } else { tr("app.github_detail.checks_noun") };
        gh_status(
            Icon::Check,
            GitHubTone::Neutral,
            tr_args_string("app.github_detail.total_noun_completed", &[("total", &total), ("noun", &noun)]),
            None,
        )
    }
}

pub(super) fn check_presentation(item: &CheckItem) -> (Icon, GitHubTone, String) {
    if item.awaiting_approval {
        return (Icon::Eye, GitHubTone::Warning, tr_string("app.github_detail.awaiting_approval"));
    }
    match item.conclusion.as_str() {
        "failure" | "timed_out" | "startup_failure" | "error" => {
            (Icon::Conflict, GitHubTone::Danger, tr_string("app.sessions_team.failed"))
        }
        "success" => (Icon::Check, GitHubTone::Success, tr_string("app.github_detail.passed")),
        "skipped" | "neutral" | "cancelled" => (Icon::Minus, GitHubTone::Neutral, item.conclusion.clone()),
        _ if item.status != "completed" && !item.status.is_empty() => {
            (Icon::Arc, GitHubTone::Warning, tr_string("common.running"))
        }
        _ => (Icon::Minus, GitHubTone::Neutral, item.status.clone()),
    }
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

/// Inline links for the sessions linked to a pull request or issue.
fn linked_sessions_bar(host: Host, mode: DetailMode, sessions: &[SessionId]) -> Option<View> {
    if sessions.is_empty() {
        return None;
    }
    let heading = if sessions.len() == 1 { tr("app.github_detail.session") } else { tr("app.github_detail.sessions") };
    let mut row = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1()
        .child(label(heading, Type::Meta).text_color(crate::ui::paint::MUTED_FG));
    for (i, sid) in sessions.iter().cloned().enumerate() {
        if i > 0 {
            row = row.child(label("\u{b7}", Type::Meta).text_color(crate::ui::paint::MUTED_FG));
        }
        let sid_nav = sid.clone();
        let link = gh_session_link(sid.0.clone())
            .on_press(move || {
                mode.after_session_open(host);
                mode.desk().open_on(&host, &sid);
            })
            .nav_focus_in_scope(2, 10 + (i.min(99) as u16), false, move || {
                mode.after_session_open(host);
                mode.desk().open_on(&host, &sid_nav);
                true
            });
        row = row.child(link);
    }
    Some(row)
}

fn issue_detail_view(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    number: u64,
    issue: Memo<Option<IssueDetail>>,
) -> View {
    let proj_stored = stored(project.clone());
    let issue_comment_count = computed(move || issue.with(|d| d.as_ref().map_or(0, |i| i.comments.len())));
    let comment_composer = comment_box(host, project, GitHubKind::Issue, number, issue_comment_count);

    let head = (!mode.is_stage()).then(|| {
        let head_key = computed(move || {
            issue.with(|d| {
                d.as_ref().map(|i| {
                    (
                        i.summary.state.clone(),
                        i.summary.number,
                        i.summary.title.clone(),
                        i.summary.author.clone(),
                        i.summary.url.clone(),
                    )
                })
            })
        });
        dynamic(move || {
            let Some((state, num, title_text, author, url)) = head_key.get() else {
                return view().into_element();
            };
            let title: SharedString = format!("#{num} {title_text}").into();
            let of = proj_stored.with(|p| item_of(host, p, &author));
            gh_detail_head(Icon::Issue, issue_tone(&state), title, of, url).into_element()
        })
    });

    let content = dynamic(move || {
        let Some(detail) = issue.get() else {
            return view().into_element();
        };
        let s = detail.summary;
        let mut badges = vec![gh_state(Icon::Issue, format_state(&s.state, false), issue_tone(&s.state))];
        badges.extend(s.labels.iter().cloned().map(gh_meta_pill));
        let linked_bar = linked_sessions_bar(host, mode, &s.linked_sessions);
        let now_ms = host.now_ms();
        let pictures = Pictures::new(detail.pictures);
        let prose = gh_markdown(host, display_body(&detail.body), &pictures);
        let comments = comments_section(host, now_ms, &detail.comments, &pictures);
        let title: SharedString = format!("#{} {}", s.number, s.title).into();
        let of = proj_stored.with(|p| item_of(host, p, &s.author));
        let stage_title = mode.is_stage().then(|| stage_detail_title(title, of));
        view()
            .gap_4()
            .child(stage_title)
            .child(view().flex_row().flex_wrap().gap_1p5().children(badges))
            .child(linked_bar)
            .child(prose)
            .child(comments)
            .into_element()
    });

    let foot = dynamic(move || {
        let Some(detail) = issue.get() else {
            return view().into_element();
        };
        let s = &detail.summary;
        let proj = proj_stored.get();
        let link_work = issue_link(s);
        let link_plan = issue_link(s);
        let work_prompt = issue_work_prompt(&detail);
        let plan_prompt = issue_brainstorm_prompt(&detail);
        let proj_work = proj.clone();
        let proj_plan = proj;

        let proj_work_nav = proj_work.clone();
        let link_work_nav = link_work.clone();
        let work_prompt_nav = work_prompt.clone();
        let proj_plan_nav = proj_plan.clone();
        let link_plan_nav = link_plan.clone();
        let plan_prompt_nav = plan_prompt.clone();

        let work_btn = button(Variant::Primary, Size::Sm, Tr("app.github_detail.work_on_issue"))
            .on_press(move || {
                start_session(
                    host,
                    mode,
                    proj_work.clone(),
                    link_work.clone(),
                    Branching::New { from: Base::Trunk },
                    work_prompt.clone(),
                );
            })
            .nav_focus_ring_in_scope(3, 10, true, move || {
                start_session(
                    host,
                    mode,
                    proj_work_nav.clone(),
                    link_work_nav.clone(),
                    Branching::New { from: Base::Trunk },
                    work_prompt_nav.clone(),
                );
                true
            });
        let plan_btn = button(Variant::Default, Size::Sm, Tr("app.github_detail.brainstorm_plan"))
            .on_press(move || {
                start_session(host, mode, proj_plan.clone(), link_plan.clone(), Branching::Here, plan_prompt.clone());
            })
            .nav_focus_in_scope(3, 20, false, move || {
                start_session(
                    host,
                    mode,
                    proj_plan_nav.clone(),
                    link_plan_nav.clone(),
                    Branching::Here,
                    plan_prompt_nav.clone(),
                );
                true
            });
        gh_detail_foot(view().flex_row().flex_wrap().items_center().gap_2().child(work_btn).child(plan_btn))
            .into_element()
    });

    let body = detail_column(mode, view().gap_4().child(content).child(comment_composer));
    let page = scroll().flex_1().min_h(px(0.0)).keyboard_dismiss_mode(KeyboardDismissMode::Interactive).child(body);
    view().flex_1().min_h(px(0.0)).child(head).child(page).child(foot)
}

/// A pull request or an issue on its way, or that could not be loaded. When the list already
/// carries a summary for it, shows its header right away above the loading line.
fn awaited_item(
    host: Host,
    project: &ProjectId,
    kind: GitHubKind,
    number: u64,
    loading: Memo<bool>,
    show_head: bool,
) -> View {
    let head = show_head
        .then(|| {
            host.github().with_untracked(|g| {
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
            })
        })
        .flatten();
    let proj = project.clone();
    match head {
        Some(head) => view().flex_1().min_h(px(0.0)).child(head).child(awaited(host, proj, kind, number, loading)),
        None => awaited(host, proj, kind, number, loading),
    }
}

/// A pull request or an issue on its way, or that could not be loaded.
fn awaited(host: Host, project: ProjectId, kind: GitHubKind, number: u64, loading: Memo<bool>) -> View {
    let error = computed(move || host.github().with(|g| g.detail_error.clone()));
    let says = move || -> SharedString {
        if loading.get() {
            tr("app.github_detail.loading_details")
        } else if let Some(why) = error.get().filter(|w| !w.trim().is_empty()) {
            why.into()
        } else {
            tr("app.github_detail.could_not_load_details")
        }
    };
    let retry = when(
        move || !loading.get(),
        move || {
            let proj = project.clone();
            let proj_nav = project.clone();
            button(Variant::Default, Size::Sm, Tr("common.try_again"))
                .on_press(move || fetch_detail(host, proj.clone(), kind, number))
                .nav_focus_in_scope(2, 10, true, move || {
                    fetch_detail(host, proj_nav.clone(), kind, number);
                    true
                })
        },
    );
    view()
        .flex_1()
        .gap_3()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_center().text_pretty().text_color(crate::ui::paint::MUTED_FG))
        .child(retry)
}

fn pull_detail_view(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    number: u64,
    pull: Memo<Option<PullDetail>>,
) -> View {
    let proj_stored = stored(project.clone());
    let active_tab = signal("conversation");
    let show_resolved = signal(false);
    let expanded_checks: Signal<HashSet<(String, String)>> = signal(HashSet::new());

    // Auto-refresh open PRs when a linked session's CI / PR Watch state changes, and poll
    // periodically while checks or mergeability are still in flight.
    let repo_slug = computed(move || {
        let from_proj = proj_stored.with(|p| project_repo_slug(host, p));
        if !from_proj.is_empty() {
            return from_proj;
        }
        pull.with(|p| p.as_ref().map(|d| d.summary.repo.to_lowercase()).unwrap_or_default())
    });
    let live = computed(move || {
        let repo = repo_slug.get();
        host.with_sessions(|all| pr_live_signal(all, &repo, number))
    });
    let prev_live = stored(RefCell::new(None::<PrLiveSignal>));
    effect(move || {
        let current = live.get();
        let changed = prev_live.with(|slot| {
            let mut prev = slot.borrow_mut();
            let changed = prev.as_ref().is_some_and(|p| *p != current);
            *prev = Some(current);
            changed
        });
        if changed {
            refresh_detail_quietly(host, proj_stored.get(), GitHubKind::PullRequest, number);
        }
    });
    set_interval(PR_DETAIL_POLL_INTERVAL, move || {
        let needs = pull.with_untracked(|p| {
            p.as_ref().is_some_and(|d| {
                let live_now = live.get_untracked();
                pull_needs_auto_poll(d, &live_now)
            })
        });
        if needs {
            refresh_detail_quietly(host, proj_stored.get(), GitHubKind::PullRequest, number);
        }
    });

    let files_key = computed(move || {
        pull.with(|p| p.as_ref().map(|d| (d.summary.repo.clone(), d.summary.number, d.summary.head_sha.clone())))
    });
    let fetch_files = move || {
        if let Some((repo, num, head)) = files_key.get_untracked() {
            request_pull_files(host, proj_stored.get(), repo, num, head);
        }
    };
    let ensure_files = move || {
        let Some(key) = files_key.get_untracked() else { return };
        let needs = host
            .github()
            .with_untracked(|g| !g.pull_files.contains_key(&key) && g.pull_files_loading.as_ref() != Some(&key));
        if needs {
            fetch_files();
        }
    };
    effect(move || {
        if active_tab.get() == "files" && files_key.get().is_some() {
            ensure_files();
        }
    });

    let tab_badges = computed(move || {
        pull.with(|p| {
            let d = p.as_ref()?;
            let mut sorted = d.checks.clone();
            sorted.sort_by_key(check_sort_rank);
            let checks_badge = checks_tab_badge(&sorted);
            let conv_total = d.comments.len() + d.threads.len();
            let conv_badge =
                (conv_total > 0).then(|| (SharedString::from(conv_total.to_string()), GitHubTone::Neutral));
            let files_badge =
                (d.changed_files > 0).then(|| (SharedString::from(d.changed_files.to_string()), GitHubTone::Neutral));
            Some((conv_badge, checks_badge, files_badge))
        })
    });
    let on_choose_tab = move |key| {
        active_tab.set(key);
        if key == "files" {
            ensure_files();
        }
    };
    let tab_bar = dynamic(move || {
        let (conv_badge, checks_badge, files_badge) = tab_badges.get().unwrap_or((None, None, None));
        let tab_items = vec![
            GhDetailTab {
                key: "conversation",
                glyph: Icon::Comment,
                label: tr("app.github_detail.conversation"),
                badge: conv_badge,
            },
            GhDetailTab {
                key: "checks",
                glyph: Icon::Check,
                label: tr("app.github_detail.checks"),
                badge: checks_badge,
            },
            GhDetailTab {
                key: "files",
                glyph: Icon::Changes,
                label: tr("app.github_detail.files"),
                badge: files_badge,
            },
        ];
        if mode.is_stage() {
            gh_detail_tabs_in_stage(tab_items, move || active_tab.get(), on_choose_tab).into_element()
        } else {
            gh_detail_tabs(tab_items, move || active_tab.get(), on_choose_tab).into_element()
        }
    });

    let head = (!mode.is_stage()).then(|| {
        let head_key = computed(move || {
            pull.with(|p| {
                p.as_ref().map(|d| {
                    (
                        d.summary.state.clone(),
                        d.summary.draft,
                        d.summary.number,
                        d.summary.title.clone(),
                        d.summary.author.clone(),
                        d.summary.url.clone(),
                    )
                })
            })
        });
        dynamic(move || {
            let Some((state, draft, num, title_text, author, url)) = head_key.get() else {
                return view().into_element();
            };
            let (glyph, tone) = pr_glyph_tone(&state, draft);
            let title: SharedString = format!("#{num} {title_text}").into();
            let of = proj_stored.with(|p| item_of(host, p, &author));
            gh_detail_head(glyph, tone, title, of, url).into_element()
        })
    });

    let offers_key = computed(move || {
        pull.with(|p| {
            p.as_ref().map(|d| {
                (
                    d.summary.state.clone(),
                    d.summary.draft,
                    d.summary.mergeable,
                    d.summary.head_sha.clone(),
                    d.summary.base_branch.clone(),
                    d.summary.head_branch.clone(),
                    d.summary.fork,
                    d.summary.linked_sessions.clone(),
                    d.branch,
                    d.allowed_merge_methods.clone(),
                )
            })
        })
    });
    let foot = dynamic(move || {
        if offers_key.get().is_none() {
            return view().into_element();
        }
        let Some(detail) = pull.get_untracked() else {
            return view().into_element();
        };
        let proj = proj_stored.get();
        let offers = if detail.summary.state.eq_ignore_ascii_case("merged") {
            merged_offers(host, proj, &detail)
        } else {
            pull_offers(host, mode, proj, &detail)
        };
        gh_detail_foot(offers).into_element()
    });

    let zone = if mode.is_stage() { NavZone::Stage } else { NavZone::Session };
    let conversation_state = computed(move || {
        pull.with(|p| {
            p.as_ref().map(|d| {
                (
                    d.summary.clone(),
                    d.additions,
                    d.deletions,
                    d.changed_files,
                    d.body.clone(),
                    d.comments.clone(),
                    d.threads.clone(),
                    Pictures::new(d.pictures.clone()),
                )
            })
        })
    });
    let conversation_body = focus_scope(
        zone,
        move || active_tab.get() == "conversation",
        false,
        None,
        move || {
            let content = dynamic(move || {
                let Some((s, additions, deletions, changed_files, body_text, comments_list, threads, pictures)) =
                    conversation_state.get()
                else {
                    return view().into_element();
                };
                let (glyph, tone) = pr_glyph_tone(&s.state, s.draft);
                let mut badges = vec![gh_state(glyph, format_state(&s.state, s.draft), tone)];
                if s.fork {
                    badges.push(gh_meta_pill(tr("app.github_detail.fork_pr")));
                }
                if s.mergeable == Mergeability::Conflicting && s.state.eq_ignore_ascii_case("open") {
                    badges.push(gh_badge(Icon::Conflict, tr("app.github_detail.merge_conflicts"), GitHubTone::Danger));
                }
                match s.review_decision {
                    ReviewDecision::Approved => {
                        badges.push(gh_badge(Icon::Check, tr("app.github_detail.approved"), GitHubTone::Success))
                    }
                    ReviewDecision::ChangesRequested => badges.push(gh_badge(
                        Icon::Comment,
                        tr("app.github_detail.changes_requested"),
                        GitHubTone::Danger,
                    )),
                    _ => {}
                }
                if let Some(ref rev_sha) = s.reviewed_head_sha {
                    let short = rev_sha.get(..7).unwrap_or(rev_sha);
                    if rev_sha == &s.head_sha {
                        badges.push(gh_meta_pill(tr_args_string(
                            "app.github_detail.reviewed_at_short",
                            &[("short", &short)],
                        )));
                    } else {
                        badges.push(gh_badge(
                            Icon::Refresh,
                            tr("app.github_detail.updated_since_review"),
                            GitHubTone::Accent,
                        ));
                    }
                }
                let branch_line = SharedString::from(format!(
                    "{} \u{2192} {} \u{b7} +{} -{} ({} files)",
                    s.head_branch, s.base_branch, additions, deletions, changed_files
                ));
                let title: SharedString = format!("#{} {}", s.number, s.title).into();
                let of = proj_stored.with(|p| item_of(host, p, &s.author));
                let stage_title = mode.is_stage().then(|| stage_detail_title(title, of));
                let meta_block = view()
                    .gap_1p5()
                    .child(label(move || branch_line.clone(), Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                    .child(linked_sessions_bar(host, mode, &s.linked_sessions));

                let now_ms = host.now_ms();
                let prose = gh_markdown(host, display_body(&body_text), &pictures);
                let comments = comments_section(host, now_ms, &comments_list, &pictures);

                let unresolved: Vec<_> = threads.iter().filter(|t| !t.resolved).collect();
                let threads_section = (!unresolved.is_empty()).then(|| {
                    let heading = tr_args("app.github_detail.review_comments_n", &[("n", &unresolved.len())]);
                    let rows: Vec<View> =
                        unresolved.into_iter().map(|t| review_thread_card(host, now_ms, t, &pictures)).collect();
                    view()
                        .gap_2()
                        .child(
                            label(move || heading.clone(), Type::Meta)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .children(rows)
                });

                let resolved: Vec<_> = threads.iter().filter(|t| t.resolved).cloned().collect();
                let resolved_count = resolved.len();
                let resolved_stored = stored(resolved);
                let resolved_section = (resolved_count > 0).then(|| {
                    let noun = if resolved_count == 1 {
                        tr("app.github_detail.resolved_thread")
                    } else {
                        tr("app.github_detail.resolved_threads")
                    };
                    let toggle = gh_section_toggle(
                        move || show_resolved.get(),
                        tr_args(
                            "app.github_detail.hide_resolved_count_noun",
                            &[("resolved_count", &resolved_count), ("noun", &noun)],
                        ),
                        tr_args(
                            "app.github_detail.show_resolved_count_noun",
                            &[("resolved_count", &resolved_count), ("noun", &noun)],
                        ),
                        move || show_resolved.update(|open| *open = !*open),
                    );
                    let list = when(
                        move || show_resolved.get(),
                        move || {
                            let rows: Vec<View> = resolved_stored
                                .with(|ts| ts.iter().map(|t| review_thread_card(host, now_ms, t, &pictures)).collect());
                            view().gap_2().children(rows)
                        },
                    );
                    view().gap_2().child(toggle).child(list)
                });

                view()
                    .gap_4()
                    .child(stage_title)
                    .child(view().flex_row().flex_wrap().items_center().gap_1p5().children(badges))
                    .child(meta_block)
                    .child(prose)
                    .child(comments)
                    .child(threads_section)
                    .child(resolved_section)
                    .into_element()
            });
            let pr_comment_count = computed(move || pull.with(|p| p.as_ref().map_or(0, |d| d.comments.len())));
            let comment_composer =
                comment_box(host, proj_stored.get(), GitHubKind::PullRequest, number, pr_comment_count);
            detail_column(mode, view().gap_4().child(content).child(comment_composer))
        },
    );

    let checks_active = move || active_tab.get() == "checks";
    let checks_state = computed(move || {
        pull.with(|p| {
            let d = p.as_ref()?;
            let mut sorted = d.checks.clone();
            sorted.sort_by_key(check_sort_rank);
            Some((d.summary.head_sha.clone(), sorted, forge_can(d, |can| can.check_logs)))
        })
    });
    let checks_body = focus_scope(zone, checks_active, false, None, move || {
        dynamic(move || {
            let Some((head_sha, sorted_checks, has_logs)) = checks_state.get() else {
                return view().into_element();
            };
            if sorted_checks.is_empty() {
                detail_column(
                    mode,
                    view().child(quiet(tr("app.github_detail.no_checks_reported_for_this_pull_request"))),
                )
                .into_element()
            } else {
                let summary = checks_summary_status(&sorted_checks, checks_active);
                let rows: Vec<AnyElement> = sorted_checks
                    .iter()
                    .map(|c| {
                        let (glyph, tone, state) = check_presentation(c);
                        if has_logs && tone == GitHubTone::Danger {
                            let expand_key = stored((head_sha.clone(), c.name.clone()));
                            let key = stored((head_sha.clone(), c.name.clone(), c.url.clone()));
                            let is_expanded =
                                move || expand_key.with(|ek| expanded_checks.with(|set| set.contains(ek)));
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
                                request_check_log(host, proj_stored.get(), commit, check, url);
                            };
                            let on_toggle = move || {
                                let ek = expand_key.get();
                                let mut opening = false;
                                expanded_checks.update(|set| {
                                    if !set.remove(&ek) {
                                        set.insert(ek);
                                        opening = true;
                                    }
                                });
                                if opening && matches!(untracked(log_state), GhCheckLogState::Idle) {
                                    fetch();
                                }
                            };
                            gh_check_log_row(
                                c.name.clone(),
                                state,
                                c.url.clone(),
                                is_expanded,
                                log_state,
                                on_toggle,
                                fetch,
                            )
                            .into_element()
                        } else {
                            gh_check_row(glyph, c.name.clone(), state, tone, c.url.clone(), checks_active)
                                .into_element()
                        }
                    })
                    .collect();
                detail_column(mode, view().gap_3().child(summary).child(view().gap_1().children(rows))).into_element()
            }
        })
    });

    let files_meta = computed(move || {
        pull.with(|p| {
            p.as_ref().map(|d| (d.additions, d.deletions, d.threads.clone(), Pictures::new(d.pictures.clone())))
        })
    });
    let pull_files_state = computed(move || {
        let key = files_key.get()?;
        let state = host.github().with(|g| {
            if let Some(files) = g.pull_files.get(&key) {
                Ok(Some(files.clone()))
            } else if g.pull_files_loading.as_ref() == Some(&key) {
                Ok(None)
            } else if let Some(err) = g.pull_files_errors.get(&key) {
                Err(err.clone())
            } else {
                Ok(None)
            }
        });
        Some((key, state))
    });
    let expanded_map: Signal<std::collections::HashSet<String>> = signal(std::collections::HashSet::new());
    let seeded_files_key: Stored<Option<(String, u64, String)>> = stored(None);
    let files_body = focus_scope(
        zone,
        move || active_tab.get() == "files",
        false,
        None,
        move || {
            dynamic(move || {
                let Some((key, state)) = pull_files_state.get() else {
                    return view().into_element();
                };
                let (total_add, total_del, threads_snapshot, pictures) = files_meta.get().unwrap_or_default();
                let all_threads = stored(threads_snapshot);
                let pictures = stored(pictures);
                match state {
                    Ok(None) => detail_column(mode, view().child(quiet(tr("app.github_detail.loading_changed_files"))))
                        .into_element(),
                    Err(why) => detail_column(
                        mode,
                        view()
                            .gap_3()
                            .child(
                                label(move || SharedString::from(why.clone()), Type::Meta)
                                    .text_pretty()
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(
                                button(Variant::Default, Size::Sm, Tr("common.retry"))
                                    .self_start()
                                    .on_press(fetch_files)
                                    .nav_focus_in_scope(2, 10, false, move || {
                                        fetch_files();
                                        true
                                    }),
                            ),
                    )
                    .into_element(),
                    Ok(Some(files)) if files.is_empty() => {
                        detail_column(mode, view().child(quiet(tr("app.github_detail.no_changed_files"))))
                            .into_element()
                    }
                    Ok(Some(files)) => {
                        let count = files.len();
                        let auto_expand_all = count <= 5;
                        if seeded_files_key.with(|prev| prev.as_ref() != Some(&key)) {
                            let initial: std::collections::HashSet<String> = files
                                .iter()
                                .filter(|f| {
                                    auto_expand_all
                                        || all_threads.with(|ts| ts.iter().any(|t| !t.resolved && t.path == f.path))
                                })
                                .map(|f| f.path.clone())
                                .collect();
                            seeded_files_key.replace(Some(key));
                            untracked(|| expanded_map.set(initial));
                        }
                        let all_paths = stored(files.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
                        let all_open = move || expanded_map.with(|set| set.len() == count);
                        let toggle_all = (count > 1).then(|| {
                            let says = move || {
                                if all_open() {
                                    tr("app.github_detail.collapse_all")
                                } else {
                                    tr("app.github_detail.expand_all")
                                }
                            };
                            let flip_all = move || {
                                if all_open() {
                                    expanded_map.set(std::collections::HashSet::new());
                                } else {
                                    expanded_map.set(all_paths.get().into_iter().collect());
                                }
                            };
                            button(Variant::Default, Size::Sm, says).on_press(flip_all).nav_focus_in_scope(
                                2,
                                10,
                                false,
                                move || {
                                    flip_all();
                                    true
                                },
                            )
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
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .tabular_nums()
                                    .font_weight(STRONG)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(toggle_all);
                        let cards: Vec<View> = files
                            .into_iter()
                            .map(|f| {
                                let path_key = stored(f.path.clone());
                                let file_threads: Vec<ReviewThread> =
                                    all_threads.with(|ts| ts.iter().filter(|t| t.path == f.path).cloned().collect());
                                let thread_count = file_threads.len();
                                let decorations = review_thread_decorations(
                                    &f.path,
                                    &f.status,
                                    &file_threads,
                                    ink(Ink::AttentionWash),
                                    ink(Ink::LiveWash),
                                );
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
                                    let now = host.now_ms();
                                    let pictures = pictures.get();
                                    threads_stored.with(|ts| {
                                        ts.iter().map(|t| review_thread_card(host, now, t, &pictures)).collect()
                                    })
                                };
                                gh_file_diff_card(
                                    f.path,
                                    f.status,
                                    f.additions,
                                    f.deletions,
                                    f.patch,
                                    thread_count,
                                    decorations,
                                    is_open,
                                    on_toggle,
                                    build_threads,
                                )
                            })
                            .collect();
                        detail_column(mode, view().gap_3().child(summary_bar).children(cards)).into_element()
                    }
                }
            })
        },
    );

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

fn review_picker(host: Host, reviewing: Signal<bool>, start: impl Fn(String, Vec<Chosen>) + Copy + 'static) -> View {
    let provider = signal(String::new());
    let model = signal(String::new());
    let agents = computed(move || host.agents());
    let active = computed(move || {
        let id = provider.get();
        agents.with(|all| match all.as_slice() {
            [only] => Some(only.id.clone()),
            _ => all.iter().find(|a| a.id == id).map(|a| a.id.clone()),
        })
    });
    let option = computed(move || {
        let id = active.get()?;
        agents.with(|all| {
            let agent = all.iter().find(|a| a.id == id)?;
            agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model) && !o.choices.is_empty()).cloned()
        })
    });
    let no_models = move || option.with(Option::is_none);
    let providers = pick(
        PickStyle::Compact,
        || tr("sessions.asks.errand.provider"),
        move || {
            agents
                .get()
                .into_iter()
                .map(|a| Pick { key: a.id.into(), name: a.name.into(), about: SharedString::default() })
                .collect()
        },
        move || active.get().map_or_else(|| tr("sessions.asks.errand.provider"), SharedString::from),
        move || agents.with(|all| all.len() < 2),
        move |key| {
            model.set(String::new());
            provider.set(key.to_string());
        },
    );
    let choices = pick(
        PickStyle::Compact,
        || tr("sessions.asks.errand.model"),
        move || {
            option
                .get()
                .into_iter()
                .flat_map(|o| o.choices)
                .map(|c| Pick { key: c.value.into(), name: c.name.into(), about: c.about.into() })
                .collect()
        },
        move || {
            if active.get().is_some() && no_models() {
                tr("common.default")
            } else if model.get().is_empty() {
                tr("sessions.asks.errand.model")
            } else {
                model.get().into()
            }
        },
        no_models,
        move |key| model.set(key.to_string()),
    );
    let selection = move || {
        let id = active.get()?;
        let chosen = option.with(|opt| {
            let Some(opt) = opt else { return Some(Vec::new()) };
            let value = model.get();
            (!value.is_empty() && opt.choices.iter().any(|c| c.value == value))
                .then(|| vec![Chosen { id: opt.id.clone(), value }])
        })?;
        Some((id, chosen))
    };
    let confirm = move || {
        let Some((id, chosen)) = untracked(selection) else { return false };
        reviewing.set(false);
        start(id, chosen);
        true
    };
    let cancel = move || {
        reviewing.set(false);
        true
    };
    on_key_with("escape", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| {
        cancel();
    });
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(providers)
        .child(choices)
        .child(
            button(Variant::Primary, Size::Sm, Tr("app.github_detail.review_pr"))
                .disabled(move || selection().is_none())
                .on_press(move || {
                    confirm();
                })
                .nav_focus_ring_in_scope_when(3, 30, false, move || selection().is_some(), confirm),
        )
        .child(
            button(Variant::Default, Size::Sm, Tr("common.cancel"))
                .on_press(move || {
                    cancel();
                })
                .nav_focus_in_scope(3, 40, false, cancel),
        )
}

/// What the foot of a pull request not merged offers: whether it merges without conflicts while
/// it is open, the sessions to start on it, and merging it in place without shifting the footer's
/// height or nesting another card.
fn pull_offers(host: Host, mode: DetailMode, project: ProjectId, detail: &PullDetail) -> View {
    let s = &detail.summary;
    let is_draft = s.draft;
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
                    MergeMethod::Squash => tr("app.github_detail.squash_into"),
                    MergeMethod::Merge => tr("app.github_detail.merge_into"),
                    MergeMethod::Rebase => tr("app.github_detail.rebase_onto"),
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
                            name: tr("app.github_detail.squash"),
                            about: tr("app.github_detail.combine_commits_into_one"),
                        },
                        MergeMethod::Merge => Pick {
                            key: "merge".into(),
                            name: tr("app.github_detail.merge"),
                            about: tr("app.github_detail.create_a_merge_commit"),
                        },
                        MergeMethod::Rebase => Pick {
                            key: "rebase".into(),
                            name: tr("app.github_detail.rebase"),
                            about: tr("app.github_detail.replay_commits_onto_base"),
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
                pick(
                    PickStyle::Compact,
                    || tr("app.github_detail.merge_method"),
                    method_picks,
                    chosen_key,
                    move || asked().is_some(),
                    pick_method,
                )
            });
            let do_confirm = move || {
                if is_draft || untracked(asked).is_some() {
                    return false;
                }
                let call = Call::GitHubMerge {
                    project: merge_proj.get(),
                    number: merge_num,
                    expected_head_sha: merge_sha.get(),
                    method: chosen_method.get_untracked(),
                    session: merge_session.get(),
                };
                act(host, GitHubAct::Merge, call);
                true
            };
            let do_cancel = move || {
                if untracked(asked).is_some() {
                    return false;
                }
                merging.set(false);
                true
            };
            let step_method = move |dir: isize| {
                if untracked(asked).is_some() {
                    return false;
                }
                let methods = allowed_methods.get();
                if methods.len() < 2 {
                    return false;
                }
                let cur = chosen_method.get_untracked();
                let pos = methods.iter().position(|m| *m == cur).unwrap_or(0);
                let next = (pos as isize + dir).rem_euclid(methods.len() as isize) as usize;
                chosen_method.set(methods[next]);
                true
            };
            let card_id = current_keybindings().map(|kb| {
                kb.register_card(
                    CardPriority::PlanSurface,
                    CardHandlers {
                        primary: Some(Rc::new(do_confirm)),
                        reject: Some(Rc::new(do_cancel)),
                        prev_page: Some(Rc::new(move || step_method(-1))),
                        next_page: Some(Rc::new(move || step_method(1))),
                        ..CardHandlers::default()
                    },
                )
            });
            let active =
                move || card_id.is_some_and(|id| current_keybindings().is_some_and(|kb| kb.is_active_card(id)));
            let says = move || {
                if asked() == Some(GitHubAct::Merge) {
                    tr("app.github_detail.merging")
                } else {
                    tr("app.github_detail.confirm_merge")
                }
            };
            let confirm = action_button(Variant::Primary, Size::Sm, says, ActionId::CardPrimary, active)
                .disabled(move || is_draft || asked().is_some())
                .on_press(move || {
                    let _ = do_confirm();
                })
                .nav_focus_ring_in_scope_when(3, 10, true, move || !is_draft && asked().is_none(), do_confirm);
            let cancel = action_button(Variant::Default, Size::Sm, tr("common.cancel"), ActionId::CardReject, active)
                .disabled(move || asked().is_some())
                .on_press(move || {
                    let _ = do_cancel();
                })
                .nav_focus_in_scope_when(3, 30, false, move || asked().is_none(), do_cancel);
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

    let show_merge = is_open && s.mergeable != Mergeability::Conflicting && !s.head_sha.is_empty();
    let can_merge = show_merge && !is_draft;
    let has_conflicts = is_open && s.mergeable == Mergeability::Conflicting;
    let review_variant = if show_merge || has_conflicts { Variant::Default } else { Variant::Primary };

    let reviewing = signal(false);
    let review_confirm = when(
        move || reviewing.get(),
        move || {
            review_picker(host, reviewing, move |agent, chosen| {
                send_session(
                    host,
                    mode,
                    Saying {
                        text: review_prompt.get(),
                        projects: vec![proj_rev.get()],
                        chosen,
                        agent: Some(agent),
                        branching: Some(b_rev.get()),
                        links: vec![link_for_review.get()],
                        ..Saying::default()
                    },
                );
            })
        },
    );
    let resting = when(
        move || !merging.get() && !reviewing.get(),
        move || {
            let do_review = move || {
                host.look_settings();
                toggled.set(true);
                reviewing.set(true);
                true
            };
            let do_carry = move || {
                start_session(host, mode, proj_carry.get(), link_for_carry.get(), b_carry.get(), carry_prompt.get());
                true
            };
            let review_btn = {
                let btn = button(review_variant, Size::Sm, Tr("app.github_detail.review_pr")).on_press(move || {
                    let _ = do_review();
                });
                if review_variant == Variant::Primary {
                    btn.nav_focus_ring_in_scope(3, 30, false, do_review)
                } else {
                    btn.nav_focus_in_scope(3, 30, false, do_review)
                }
            };
            let carry_btn = button(Variant::Default, Size::Sm, Tr("app.github_detail.carry_on_fix"))
                .on_press(move || {
                    let _ = do_carry();
                })
                .nav_focus_in_scope(3, 20, !can_merge && !has_conflicts, do_carry);
            let open_merge = move || {
                if !can_merge {
                    return false;
                }
                toggled.set(true);
                merging.set(true);
                true
            };
            let resolve_conflicts = move || {
                start_session(
                    host,
                    mode,
                    proj_conf.get(),
                    link_for_conflict.get(),
                    b_conf.get(),
                    conflict_prompt.get(),
                );
                true
            };
            let card_id = (can_merge || has_conflicts)
                .then(|| {
                    current_keybindings().map(|kb| {
                        let primary: Rc<dyn Fn() -> bool> =
                            if can_merge { Rc::new(open_merge) } else { Rc::new(resolve_conflicts) };
                        kb.register_card(
                            CardPriority::PlanSurface,
                            CardHandlers { primary: Some(primary), ..CardHandlers::default() },
                        )
                    })
                })
                .flatten();
            let active =
                move || card_id.is_some_and(|id| current_keybindings().is_some_and(|kb| kb.is_active_card(id)));
            let conflict_btn = has_conflicts.then(|| {
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    tr("app.github_detail.resolve_conflicts"),
                    ActionId::CardPrimary,
                    active,
                )
                .on_press(move || {
                    let _ = resolve_conflicts();
                })
                .nav_focus_ring_in_scope(3, 15, true, resolve_conflicts)
            });
            let merge_btn = show_merge.then(|| {
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    tr("app.github_detail.merge_pr"),
                    ActionId::CardPrimary,
                    active,
                )
                .disabled(!can_merge)
                .on_press(move || {
                    let _ = open_merge();
                })
                .nav_focus_ring_in_scope_when(3, 10, can_merge, move || can_merge, open_merge)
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

    view().child(resting).child(merge_confirm).child(review_confirm)
}

/// Whether an open pull request merges into its base without conflicts, as GitHub's merge box
/// says it.
fn conflicts(s: &PullSummary) -> View {
    let base = &s.base_branch;
    match s.mergeable {
        Mergeability::Mergeable => gh_status(
            Icon::Check,
            GitHubTone::Success,
            tr_args_string("app.github_detail.no_conflicts_with_base", &[("base", &base)]),
            s.draft.then(|| tr("app.github_detail.draft_pr_cannot_be_merged")),
        ),
        Mergeability::Conflicting => gh_status(
            Icon::Conflict,
            GitHubTone::Danger,
            tr_args_string("app.github_detail.conflicts_with_base", &[("base", &base)]),
            Some(tr("app.github_detail.they_must_be_resolved_before_it_can_be_m")),
        ),
        Mergeability::Unknown => gh_status(
            Icon::Arc,
            GitHubTone::Warning,
            tr_args_string("app.github_detail.conflicts_with_base_not_known_yet", &[("base", &base)]),
            Some(tr("app.github_detail.github_is_still_checking_open_it_again_i")),
        ),
    }
}

/// Whether the forge of `detail` does what `can` names. A host too old to tell only has GitHub's, which
/// does it all; once `capabilities.declared` is set (as for current adapters and plugin forges),
/// false flags are honored even when every optional capability is off.
fn forge_can(detail: &PullDetail, can: fn(&ForgeCapabilities) -> bool) -> bool {
    (!detail.capabilities.declared && detail.capabilities.is_empty()) || can(&detail.capabilities)
}

/// What the foot of a merged pull request says and offers, as GitHub's does: where it merged and
/// what is left of its branch, deleting that branch while some is left, and reverting it.
fn merged_offers(host: Host, project: ProjectId, detail: &PullDetail) -> View {
    let s = &detail.summary;
    let (number, branch) = (s.number, &s.head_branch);
    let then = match detail.branch {
        BranchLeft::Deletable => {
            Some(tr_args_string("app.github_detail.its_branch_branch_can_be_deleted", &[("branch", &branch)]))
        }
        BranchLeft::Deleted => {
            Some(tr_args_string("app.github_detail.its_branch_branch_is_deleted", &[("branch", &branch)]))
        }
        BranchLeft::Kept => None,
    };
    let merged = gh_status(
        Icon::Merged,
        GitHubTone::Done,
        tr_args_string("app.github_detail.merged_into_base", &[("base", &s.base_branch)]),
        then.map(SharedString::from),
    );
    let asked = asked(host);
    let deleting = project.clone();
    let delete = (detail.branch == BranchLeft::Deletable).then(|| {
        let deleting_nav = deleting.clone();
        let says = move || {
            if asked() == Some(GitHubAct::DeleteBranch) {
                tr("app.github_detail.deleting_branch")
            } else {
                tr("app.github_detail.delete_branch")
            }
        };
        button(Variant::Default, Size::Sm, says)
            .disabled(move || asked().is_some())
            .on_press(move || {
                act(host, GitHubAct::DeleteBranch, Call::GitHubDeleteBranch { project: deleting.clone(), number })
            })
            .nav_focus_in_scope_when(
                3,
                10,
                false,
                move || asked().is_none(),
                move || {
                    act(
                        host,
                        GitHubAct::DeleteBranch,
                        Call::GitHubDeleteBranch { project: deleting_nav.clone(), number },
                    );
                    true
                },
            )
    });
    let revert = forge_can(detail, |can| can.revert_pr).then(|| {
        let revert_proj = project.clone();
        let says = move || {
            if asked() == Some(GitHubAct::Revert) {
                tr("app.github_detail.reverting")
            } else {
                tr("app.github_detail.revert")
            }
        };
        button(Variant::Default, Size::Sm, says)
            .disabled(move || asked().is_some())
            .on_press(move || act(host, GitHubAct::Revert, Call::GitHubRevert { project: project.clone(), number }))
            .nav_focus_in_scope_when(
                3,
                20,
                false,
                move || asked().is_none(),
                move || {
                    act(host, GitHubAct::Revert, Call::GitHubRevert { project: revert_proj.clone(), number });
                    true
                },
            )
    });
    view().gap_2p5().child(merged).child(view().flex_row().flex_wrap().gap_2().child(delete).child(revert))
}

#[cfg(test)]
mod tests {
    use nsh_core::color::rgb;

    use super::*;

    #[test]
    fn review_picker_requires_a_matching_model_and_only_starts_on_confirmation() {
        use icebow_client::Update;
        use icebow_proto::{AgentOffer, AgentOption, HostSettings, OptionChoice};
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;

        #[component]
        fn ReviewHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-review-picker-{}", std::process::id()));
            let desk = crate::desk::Desk::test_with_homes(&[home]);
            let host = desk.hosts()[0];
            let agent = |name: &str| AgentOffer {
                id: name.to_lowercase(),
                name: name.into(),
                found: true,
                options: vec![AgentOption {
                    id: format!("{name}-model"),
                    category: "model".into(),
                    choices: vec![OptionChoice {
                        value: "shared".into(),
                        name: "Shared model".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
            host.hear_for_test(Update::Settings(Box::new(HostSettings {
                agents: vec![agent("First"), agent("Second")],
                ..Default::default()
            })));
            let reviewing = signal(false);
            let result = signal(SharedString::default());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .justify_end()
                    .child(label(move || result.get(), Type::Body))
                    .child(button(Variant::Default, Size::Sm, "Open").on_press(move || reviewing.set(true)))
                    .child(when(
                        move || reviewing.get(),
                        move || {
                            review_picker(host, reviewing, move |id, chosen| {
                                result.set(format!("{} {} {}", id, chosen[0].id, chosen[0].value).into());
                            })
                        },
                    ))
            })
        }
        let mut config = EngineConfig::new(Root::of::<ReviewHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(720.0), Points(640.0));
        let mut app = Headless::start(config).unwrap();
        let press = |app: &mut Headless, selector: &str| {
            app.wait_for(selector).unwrap();
            app.press(selector).unwrap();
        };
        for cancel in [true, false] {
            press(&mut app, "text:Open");
            press(&mut app, "text:Provider");
            press(&mut app, "label:Provider: First");
            press(&mut app, "text:Model");
            press(&mut app, "label:Model: Shared model");
            if cancel {
                press(&mut app, "text:Cancel");
                app.wait_for_gone("text:Cancel", Duration::from_secs(2)).unwrap();
                assert_eq!(app.screen().count("text:first First-model shared").unwrap(), 0);
            }
        }
        app.wait_for_gone("label:Provider: Second", Duration::from_secs(2)).unwrap();
        press(&mut app, "label:Provider: First");
        press(&mut app, "label:Provider: Second");
        app.wait_for("text:Model").unwrap();
        assert!(app.press("text:Review PR").is_err());
        press(&mut app, "text:Model");
        press(&mut app, "label:Model: Shared model");
        press(&mut app, "text:Review PR");
        app.wait_for("text:second Second-model shared").unwrap();
    }

    fn thread(path: &str, line: Option<u32>, resolved: bool) -> ReviewThread {
        ReviewThread {
            id: String::new(),
            path: path.to_owned(),
            line,
            author: String::new(),
            body: String::new(),
            resolved,
            updated_ms: 0,
            comments: Vec::new(),
        }
    }

    #[test]
    fn forge_can_distinguishes_old_host_defaults_from_declared_empty_plugin_capabilities() {
        let old_host = PullDetail::default();
        assert!(forge_can(&old_host, |c| c.revert_pr));
        assert!(forge_can(&old_host, |c| c.check_logs));

        let bare_plugin = PullDetail {
            capabilities: ForgeCapabilities { declared: true, ..ForgeCapabilities::default() },
            ..PullDetail::default()
        };
        assert!(!forge_can(&bare_plugin, |c| c.revert_pr));
        assert!(!forge_can(&bare_plugin, |c| c.check_logs));
        assert!(!forge_can(&bare_plugin, |c| c.delete_remote_branch));

        let capable_plugin = PullDetail {
            capabilities: ForgeCapabilities { declared: true, check_logs: true, ..ForgeCapabilities::default() },
            ..PullDetail::default()
        };
        assert!(forge_can(&capable_plugin, |c| c.check_logs));
        assert!(!forge_can(&capable_plugin, |c| c.revert_pr));
    }

    #[test]
    fn review_thread_decorations_maps_dedupes_and_handles_removed_files() {
        let unresolved_bg = AdaptiveColor::new(rgb(0xFFF3E0), rgb(0x3A2A12));
        let resolved_bg = AdaptiveColor::new(rgb(0xEEEEF0), rgb(0x2C2C2E));
        let unresolved_style = Style::from(StyleRefinement::default().bg(unresolved_bg));
        let resolved_style = Style::from(StyleRefinement::default().bg(resolved_bg));

        let threads = vec![
            thread("src/lib.rs", None, false),
            thread("src/lib.rs", Some(0), false),
            thread("src/lib.rs", Some(25), true),
            thread("src/lib.rs", Some(10), true),
            thread("src/lib.rs", Some(10), false),
        ];
        let decs = review_thread_decorations("src/lib.rs", "modified", &threads, unresolved_bg, resolved_bg);
        assert_eq!(decs.len(), 2);

        // Line 10 has both a resolved and unresolved thread -> collapsed, unresolved wins.
        assert_eq!(decs[0].side, DiffSide::New);
        assert_eq!(decs[0].path, Some(SharedString::from("src/lib.rs")));
        assert_eq!(decs[0].range, EditorRange::new(EditorPosition::new(9, 0), EditorPosition::new(9, u32::MAX)));
        assert_eq!(decs[0].line_style.as_ref(), Some(&unresolved_style));

        // Line 25 has only a resolved thread -> resolved highlight.
        assert_eq!(decs[1].side, DiffSide::New);
        assert_eq!(decs[1].path, Some(SharedString::from("src/lib.rs")));
        assert_eq!(decs[1].range, EditorRange::new(EditorPosition::new(24, 0), EditorPosition::new(24, u32::MAX)));
        assert_eq!(decs[1].line_style.as_ref(), Some(&resolved_style));

        // Removed files anchor decorations to DiffSide::Old.
        let removed = review_thread_decorations(
            "src/old.rs",
            "removed",
            &[thread("src/old.rs", Some(3), false)],
            unresolved_bg,
            resolved_bg,
        );
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].side, DiffSide::Old);
        assert_eq!(removed[0].path, Some(SharedString::from("src/old.rs")));
        assert_eq!(removed[0].range, EditorRange::new(EditorPosition::new(2, 0), EditorPosition::new(2, u32::MAX)));
    }
}
