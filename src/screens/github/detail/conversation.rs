//! What is said of a pull request or an issue: its description, the sessions on it, the comments on
//! its lines still to be settled, and the talk below, with a place to join in.

use icebow_proto::{Call, GitHubComment, PullDetail, ReviewThread, SessionId, SessionState};
use nsh_core::prelude::*;

use super::{
    super::{
        markdown::{Pictures, display_body, gh_markdown},
        standing::AtIt,
    },
    shown::Shown,
};
use crate::{
    host::{ForgeAct, Host},
    i18n::{tr, tr_args},
    timeline,
    ui::{
        LiveText, ReviewThreadEntry, STRONG, Type, gh_comment_card, gh_comment_composer, gh_folding, gh_meta_pill,
        gh_review_thread_card, gh_section_toggle, gh_session_row, label, mono,
    },
};
pub(super) fn comment_box(shown: Shown, comment_count: Memo<usize>) -> View {
    let draft = signal(String::new());
    let posting = move || shown.doing() == Some(ForgeAct::Comment);
    let pending_baseline: Stored<Option<usize>> = stored(None);
    effect(move || {
        let is_posting = posting();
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
        posting,
        move || shown.doing().is_some(),
        move |text| draft.set(text),
        move || {
            let body = draft.get_untracked();
            if body.trim().is_empty() {
                return;
            }
            pending_baseline.replace(Some(comment_count.get_untracked()));
            let (project, kind, number) = (shown.project(), shown.kind(), shown.number());
            shown.act(ForgeAct::Comment, Call::GitHubComment { project, kind, number, body });
        },
    )
}

pub(super) fn live_age(host: Host, updated_ms: u64) -> Option<LiveText> {
    (updated_ms > 0)
        .then(|| Box::new(move || SharedString::from(timeline::brief(host.now_ms(), updated_ms))) as LiveText)
}

pub(super) fn comments_section(host: Host, comments: &[GitHubComment], pictures: &Pictures) -> Option<View> {
    (!comments.is_empty()).then(|| {
        let heading = tr_args("app.github_detail.comments_n", &[("n", &comments.len())]);
        let rows: Vec<View> = comments
            .iter()
            .map(|c| {
                gh_comment_card(
                    c.author.clone(),
                    live_age(host, c.updated_ms),
                    gh_markdown(host, c.body.trim().to_owned(), pictures),
                )
            })
            .collect();
        view().gap_2().child(section_heading(heading)).children(rows)
    })
}

pub(super) fn review_thread_card(host: Host, thread: &ReviewThread, pictures: &Pictures) -> View {
    let entries: Vec<ReviewThreadEntry> = thread
        .entries()
        .into_iter()
        .map(|c| (c.author, live_age(host, c.updated_ms), gh_markdown(host, c.body.trim().to_owned(), pictures)))
        .collect();
    gh_review_thread_card(thread.path.clone(), thread.line, thread.resolved, entries)
}

/// The description, folded while it is long, until `unfolded`.
pub(super) fn description(host: Host, body: &str, pictures: &Pictures, unfolded: Signal<bool>) -> View {
    let looks_long = body.len() > 900 || body.lines().count() > 14;
    gh_folding(gh_markdown(host, display_body(body), pictures), looks_long, unfolded)
}

/// The branches of `pull` and how much it changes.
pub(super) fn branch_line(pull: &PullDetail) -> View {
    let of = &pull.summary;
    let branches = SharedString::from(format!("{} \u{2192} {}", of.head_branch, of.base_branch));
    let files = if pull.changed_files == 1 {
        tr("app.github_detail.one_file")
    } else {
        tr_args("app.github_detail.files_n", &[("n", &pull.changed_files)])
    };
    let size = SharedString::from(format!("+{} \u{2212}{} \u{b7} {files}", pull.additions, pull.deletions));
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x_2()
        .gap_y_1()
        .text_color(crate::ui::paint::MUTED_FG)
        .child(mono(move || branches.clone(), Type::Meta).text_pretty().flex_shrink(1.0).min_w(px(0.0)))
        .child(label(move || size.clone(), Type::Meta).tabular_nums().flex_shrink_0())
        .child(of.fork.then(|| gh_meta_pill(tr("app.github_detail.fork_pr"))))
}

/// The sessions linked to it, each opened when pressed.
pub(super) fn session_rows(host: Host, shown: Shown, linked: Vec<SessionId>) -> impl IntoElement {
    when(
        {
            let any = !linked.is_empty();
            move || any
        },
        move || {
            let linked = linked.clone();
            let rows = computed(move || {
                host.with_sessions(|all| {
                    let row = |(at, id): (usize, &SessionId)| {
                        let known = all.iter().find(|session| session.id == *id);
                        SessionRow {
                            at: at as u16,
                            title: known.map(|s| s.title.clone()).filter(|t| !t.trim().is_empty()),
                            at_it: known.and_then(|s| match s.state {
                                SessionState::Waiting => Some(AtIt::Asks),
                                SessionState::Running => Some(AtIt::Works),
                                SessionState::Done | SessionState::Stopped => None,
                            }),
                            id: id.clone(),
                        }
                    };
                    linked.iter().enumerate().map(row).collect::<Vec<_>>()
                })
            });
            view().gap_1p5().child(each(
                move || rows.get(),
                |row| row.id.clone(),
                move |row: ReadSignal<SessionRow>, _: ReadSignal<usize>| {
                    dynamic(move || {
                        let SessionRow { id, title, at_it, at } = row.get();
                        let title = SharedString::from(title.unwrap_or_else(|| id.0.clone()));
                        let id = stored(id);
                        let stands = at_it.map(|at_it| (at_it.says(), at_it.paint()));
                        gh_session_row(title, stands, at_it == Some(AtIt::Works), 10 + at.min(9), move || {
                            shown.open(&id.get());
                        })
                    })
                },
            ))
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionRow {
    id: SessionId,
    title: Option<String>,
    at_it: Option<AtIt>,
    at: u16,
}

/// The comments on lines of `threads`: those still to be settled, and the others once asked for.
pub(super) struct Threads {
    pub(super) unresolved: Option<View>,
    pub(super) resolved: Option<View>,
}

impl Threads {
    pub(super) fn new(host: Host, threads: &[ReviewThread], pictures: &Pictures, show_resolved: Signal<bool>) -> Self {
        let (resolved, unresolved): (Vec<_>, Vec<_>) = threads.iter().cloned().partition(|thread| thread.resolved);
        Self {
            unresolved: (!unresolved.is_empty()).then(|| {
                let heading = tr_args("app.github_detail.review_comments_n", &[("n", &unresolved.len())]);
                let cards: Vec<View> = unresolved.iter().map(|t| review_thread_card(host, t, pictures)).collect();
                view().gap_2().child(section_heading(heading)).children(cards)
            }),
            resolved: (!resolved.is_empty()).then(|| resolved_threads(host, resolved, pictures.clone(), show_resolved)),
        }
    }
}

fn section_heading(says: SharedString) -> Text {
    label(move || says.clone(), Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG)
}

fn resolved_threads(host: Host, resolved: Vec<ReviewThread>, pictures: Pictures, shown: Signal<bool>) -> View {
    let count = resolved.len();
    let noun = tr(if count == 1 { "app.github_detail.resolved_thread" } else { "app.github_detail.resolved_threads" });
    let says = |key| tr_args(key, &[("resolved_count", &count), ("noun", &noun)]);
    let toggle = gh_section_toggle(
        move || shown.get(),
        says("app.github_detail.hide_resolved_count_noun"),
        says("app.github_detail.show_resolved_count_noun"),
        move || shown.update(|open| *open = !*open),
    );
    let resolved = stored(resolved);
    let list = when(
        move || shown.get(),
        move || {
            let cards: Vec<View> =
                resolved.with(|threads| threads.iter().map(|t| review_thread_card(host, t, &pictures)).collect());
            view().gap_2().children(cards)
        },
    );
    view().gap_2().child(toggle).child(list)
}
