//! The list of the GitHub view: pull requests or issues, grouped by what each waits for, with the
//! filter above it, and which project and kind are listed.

use std::collections::HashSet;

use icebow_proto::GitHubKind;
use nsh_core::prelude::*;

use super::{
    empty::{empty_state, quiet},
    heads_in_bar,
    queue::{Entry, EntryId, Queue},
    repos::{Rest, Source},
    standing::Group,
    state::{Open, is_on_github},
};
use crate::{
    i18n::{Tr, tr, tr_args, tr_string},
    keybindings::{ActionId, current_keybindings},
    timeline,
    ui::{
        GH_READING, GhRow, Icon, NavFocusable, Pick, PickStyle, SegmentedStyle, Size, Variant, button, gh_group_head,
        gh_group_toggle, gh_item_row, gh_search_input, note, pick as pick_one, segmented,
    },
};

/// The list of pull requests or issues browsed, its filter above it. Its rows show which one is
/// picked; a `chevron` on each says it opens instead of the list (no room beside it).
pub(super) fn list_pane(open: Open, chevron: bool) -> View {
    let field = element_ref();
    if let Some(kb) = current_keybindings() {
        let focus = move || {
            field.focus();
            true
        };
        kb.register_action_when(ActionId::GitHubFilter, move || !open.is_deciding(), focus);
    }
    let search = gh_search_input(
        field,
        move || open.typed(),
        tr_string("app.screens_github.filter"),
        move |text| open.type_in(text),
        move || open.search(),
        move || open.type_in(String::new()),
    );
    let controls = view()
        .flex_shrink_0()
        .px_3()
        .pt_2p5()
        .pb_1()
        .gap_2()
        .child((!heads_in_bar()).then(|| heads(open, true)))
        .child(view().flex_row().child(search));

    let rows = scroll()
        .flex_1()
        .min_h(px(0.0))
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .fading_edge_length(|| nsh_core::FadingEdge { start: px(12.0), end: px(0.0) })
        .child(view().w_full().max_w(px(GH_READING)).self_center().px_2().pb_3().child(listed(open, chevron)));
    view().flex_1().min_h(px(0.0)).child(controls).child(rows)
}

/// What there is instead of rows, or that there are some.
#[derive(Clone, PartialEq)]
enum Shows {
    Loading,
    SignedOut,
    Failed(String),
    Rows,
}

/// One line of the list, as it is read from top to bottom.
#[derive(Clone, PartialEq)]
enum Line {
    Trouble(String),
    Head(Group, usize),
    Item(Box<Entry>),
    NothingOpen,
    /// There are more open ones than are listed.
    More,
    /// Unfolds those merged and closed.
    Closed,
    NothingClosed,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum LineKey {
    Item(EntryId),
    Head(Group),
    Other(u8),
}

impl Line {
    fn key(&self) -> LineKey {
        match self {
            Self::Item(entry) => LineKey::Item(entry.id()),
            Self::Head(group, _) => LineKey::Head(*group),
            Self::Trouble(_) => LineKey::Other(0),
            Self::NothingOpen => LineKey::Other(1),
            Self::More => LineKey::Other(2),
            Self::Closed => LineKey::Other(3),
            Self::NothingClosed => LineKey::Other(4),
        }
    }

    /// The lines of `entries`, which come group by group. The closed ones are there `with_closed`, and
    /// may still be on their way while the list `comes`.
    fn of(entries: Vec<Entry>, rest: Rest, with_closed: bool, comes: bool) -> Vec<Self> {
        let first_closed = entries.partition_point(|entry| entry.group != Group::Closed);
        let mut entries = entries;
        let closed = entries.split_off(first_closed);
        let mut lines = Vec::new();
        if !rest.trouble.is_empty() {
            lines.push(Self::Trouble(rest.trouble));
        }
        if entries.is_empty() {
            lines.push(Self::NothingOpen);
        }
        for alike in entries.chunk_by(|a, b| a.group == b.group) {
            lines.push(Self::Head(alike[0].group, alike.len()));
            lines.extend(alike.iter().cloned().map(Box::new).map(Self::Item));
        }
        if rest.more {
            lines.push(Self::More);
        }
        lines.push(Self::Closed);
        if with_closed {
            if closed.is_empty() && !comes {
                lines.push(Self::NothingClosed);
            }
            lines.extend(closed.into_iter().map(Box::new).map(Self::Item));
        }
        lines
    }
}

fn listed(open: Open, chevron: bool) -> impl IntoElement {
    let queue = computed(move || open.queue());
    let signed_out = computed(move || needs_github_sign_in(open));
    let comes = computed(move || open.is_listing());
    let shows = computed(move || {
        queue.with(|queue| match queue {
            Queue::Loading => Shows::Loading,
            Queue::Failed(_) if signed_out.get() => Shows::SignedOut,
            Queue::Failed(why) => Shows::Failed(why.clone()),
            Queue::Listed(..) => Shows::Rows,
        })
    });
    let lines = computed(move || match queue.get() {
        Queue::Listed(entries, rest) => Line::of(entries, rest, open.shows_closed(), comes.get()),
        Queue::Loading | Queue::Failed(_) => Vec::new(),
    });
    unfold_as_one_closes(open, queue);
    dynamic(move || match shows.get() {
        Shows::Loading => quiet(tr("app.screens_github.loading_from_github")),
        Shows::SignedOut => not_connected(open),
        Shows::Failed(why) if why.is_empty() => quiet(tr("app.screens_github.could_not_load_github_items")),
        Shows::Failed(why) => quiet(SharedString::from(why)),
        Shows::Rows => untracked(|| {
            let line = move |line: ReadSignal<Line>, _: ReadSignal<usize>| line_view(open, line, comes, chevron);
            view().w_full().min_w(px(0.0)).child(each(move || lines.get(), Line::key, line)).into_element()
        }),
    })
}

/// Unfolds the merged and closed ones as one of the open ones listed joins them, so that what was
/// just merged is seen to be.
fn unfold_as_one_closes(open: Open, queue: Memo<Queue>) {
    let seen_open = stored(SeenOpen::default());
    effect(move || {
        let closes = queue.with(|queue| seen_open.with(|seen| seen.one_closes(queue)));
        if closes && !untracked(|| open.shows_closed()) {
            untracked(|| open.show_closed(true));
        }
    });
}

/// Those of the list that were open when last seen, whether a filter hides them since or not.
#[derive(Default)]
struct SeenOpen(HashSet<EntryId>);

impl SeenOpen {
    /// Whether one of them is closed in `queue`, as the list stands now.
    fn one_closes(&mut self, queue: &Queue) -> bool {
        let Queue::Listed(entries, _) = queue else {
            // Another list comes.
            self.0.clear();
            return false;
        };
        let mut closes = false;
        for entry in entries {
            if entry.group == Group::Closed {
                closes |= self.0.remove(&entry.id());
            } else {
                self.0.insert(entry.id());
            }
        }
        closes
    }
}

fn line_view(open: Open, line: ReadSignal<Line>, comes: Memo<bool>, chevron: bool) -> AnyElement {
    let hint = |says: SharedString| view().px_2p5().py_2().child(note(move || says.clone())).into_element();
    match line.get_untracked() {
        Line::Trouble(_) => view()
            .px_2p5()
            .pt_2()
            .child(note(move || {
                line.with(
                    |line| if let Line::Trouble(why) = line { why.clone().into() } else { SharedString::default() },
                )
            }))
            .into_element(),
        Line::Head(group, _) => {
            let count = move || line.with(|line| if let Line::Head(_, count) = line { *count } else { 0 });
            gh_group_head(group.name(), group.paint(), count).into_element()
        }
        Line::Item(entry) => item(open, *entry, line, chevron).into_element(),
        Line::NothingOpen => quiet(move || {
            tr(if open.kind() == GitHubKind::Issue {
                "app.screens_github.no_matching_issues"
            } else {
                "app.screens_github.no_matching_pull_requests"
            })
        }),
        Line::More => hint(tr("app.github_list.only_the_newest")),
        Line::NothingClosed => hint(tr("app.github_list.nothing_closed")),
        Line::Closed => {
            let name = move || {
                if open.kind() == GitHubKind::Issue { tr("app.github_list.closed") } else { Group::Closed.name() }
            };
            let unfolded = move || open.shows_closed();
            gh_group_toggle(
                name,
                unfolded,
                move || unfolded() && comes.get(),
                move || {
                    open.show_closed(!untracked(unfolded));
                },
            )
            .into_element()
        }
    }
}

fn item(open: Open, first: Entry, line: ReadSignal<Line>, chevron: bool) -> View {
    let clock = open.desk();
    let entry = computed(move || {
        line.with(|line| if let Line::Item(entry) = line { Entry::clone(entry) } else { first.clone() })
    });
    let row = computed(move || {
        entry.with(|entry| {
            let key = if entry.kind == GitHubKind::Issue {
                "app.screens_github.issue_number_title"
            } else {
                "app.screens_github.pull_request_number_title"
            };
            let flag = entry.flag.as_ref().map(|flag| (flag.says(), flag.paint()));
            let named = tr_args(key, &[("number", &entry.number), ("title", &entry.title)]);
            GhRow {
                look: entry.look,
                title: entry.title.clone(),
                of: entry.of.clone(),
                age: if entry.updated_ms > 0 {
                    timeline::brief(clock.current().now_ms(), entry.updated_ms).into()
                } else {
                    SharedString::default()
                },
                doing: entry.doing(),
                spoken: match &flag {
                    Some((says, _)) => format!("{named}, {says}").into(),
                    None => named,
                },
                flag,
            }
        })
    });
    let picked = computed(move || entry.with(|entry| entry.at.as_ref().is_some_and(|at| open.is_picked(at))));
    gh_item_row(
        row,
        move || picked.get(),
        chevron,
        move || {
            if let Some(at) = entry.with_untracked(|entry| entry.at.clone()) {
                open.pick_row(at);
            }
        },
    )
}

/// Whether GitHub's sign-in is what the list lacks: on the computer of the repository listed, or on the
/// current one while no computer has a repository to list.
pub(super) fn needs_github_sign_in(open: Open) -> bool {
    let signed_out = |host: crate::host::Host| host.github_signed_in() == Some(false);
    match open.source() {
        Some(of) => signed_out(of.host) && is_on_github(of.host, &of.project),
        None => signed_out(open.desk().current()) && open.desk().browsable_repos().is_empty(),
    }
}

/// Shown in place of the list when this computer's GitHub connector is signed out, instead of the
/// sign-in hint `gh` itself prints: a button straight to GitHub's sign-in in Settings → Connectors.
fn not_connected(open: Open) -> AnyElement {
    let connect = button(Variant::Primary, Size::Md, Tr("app.screens_github.connect_github"))
        .test_id("github-connect")
        .on_press(move || open.connect_github())
        .nav_focus_in_scope(2, 10, true, move || {
            open.connect_github();
            true
        });
    empty_state(
        Icon::PullRequest,
        tr("app.screens_github.github_isnt_connected"),
        tr("app.screens_github.sign_in_to_github_on_this_computer_to_se"),
        Some(connect.into_element()),
    )
}

/// Which project is listed and whether pull requests or issues. When `fill` is true (stacked
/// above the filter row in the list header), the kind segmented control stays on the same row and
/// expands to the trailing edge, letting long
/// project names truncate inside the picker.
pub(super) fn heads(open: Open, fill: bool) -> View {
    let kind = computed(move || open.kind());
    let ways = vec![
        ("pr", Some(Icon::PullRequest), Tr("github.kind.pull_requests")),
        ("issue", Some(Icon::Issue), Tr("github.kind.issues")),
    ];
    let chosen = move || if kind.get() == GitHubKind::Issue { "issue" } else { "pr" };
    let on_choose = move |picked: &'static str| {
        let next = if picked == "issue" { GitHubKind::Issue } else { GitHubKind::PullRequest };
        open.set_kind(next);
    };
    let style = if fill { SegmentedStyle::Fill } else { SegmentedStyle::Standard };
    let tabs = segmented("app.screens_github.github_kind", style, ways, chosen, on_choose);
    view()
        .flex_row()
        .when(!fill, |v| v.flex_wrap())
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(project_pick(open))
        .child(view().flex_shrink_0().when(fill, |v| v.flex_grow(1.0)).child(tabs))
}

/// Which repository is listed, all of them first; none while there is only one. One that several
/// computers have is there once.
fn project_pick(open: Open) -> impl IntoElement {
    let repos = computed(move || open.desk().browsable_repos());
    let projects = computed(move || {
        let all = Pick { key: "".into(), name: tr("github.all_projects"), about: "".into() };
        let each = repos.with(|repos| {
            let pick = |repo: &crate::desk::MergedProject| Pick {
                key: repo.key.clone(),
                name: repo.project.name.clone().into(),
                about: "".into(),
            };
            repos.iter().map(pick).collect::<Vec<_>>()
        });
        std::iter::once(all).chain(each).collect::<Vec<_>>()
    });
    let chosen = move || {
        open.source()
            .and_then(|of| {
                repos.with(|repos| {
                    repos.iter().find(|repo| repo.contains_copy(&of.host, &of.project)).map(|repo| repo.key.clone())
                })
            })
            .unwrap_or_default()
    };
    let choose = move |key: &SharedString| {
        open.set_source(repos.with_untracked(|repos| repos.iter().find(|repo| repo.key == *key).map(Source::merged)));
    };
    let many = computed(move || projects.with(|all| all.len() > 2));
    when(
        move || many.get(),
        move || {
            view().min_w(px(0.0)).flex_shrink(1.0).child(pick_one(
                PickStyle::Standard,
                || tr("app.files_changes.project"),
                move || projects.get(),
                chosen,
                || false,
                choose,
            ))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::GitHubTone;

    fn entry(number: u64, group: Group) -> Entry {
        Entry {
            at: None,
            kind: GitHubKind::PullRequest,
            number,
            title: SharedString::default(),
            of: SharedString::default(),
            look: (Icon::PullRequest, GitHubTone::Success),
            updated_ms: 0,
            group,
            flag: None,
        }
    }

    /// `ready 2, #1, #2` as a line would be read out.
    fn read(entries: &[(u64, Group)], rest: Rest, with_closed: bool, comes: bool) -> Vec<String> {
        let entries = entries.iter().map(|(number, group)| entry(*number, *group)).collect();
        let lines = Line::of(entries, rest, with_closed, comes);
        let said = |line: Line| match line {
            Line::Trouble(why) => why,
            Line::Head(group, count) => format!("{group:?} {count}"),
            Line::Item(entry) => format!("#{}", entry.number),
            Line::NothingOpen => "nothing open".into(),
            Line::More => "more".into(),
            Line::Closed => "closed".into(),
            Line::NothingClosed => "nothing closed".into(),
        };
        lines.into_iter().map(said).collect()
    }

    #[test]
    fn each_group_is_headed_by_its_count_and_the_closed_ones_stay_folded_until_asked_for() {
        let all = [(1, Group::Ready), (2, Group::Ready), (3, Group::Fix), (4, Group::Closed)];
        let open = ["Ready 2", "#1", "#2", "Fix 1", "#3", "closed"];
        assert_eq!(read(&all, Rest::default(), false, false), open);
        assert_eq!(read(&all, Rest::default(), true, false), [&open[..], &["#4"]].concat());
        let rest = Rest { trouble: "studio is offline".into(), more: true };
        assert_eq!(read(&all[2..3], rest, false, false), ["studio is offline", "Fix 1", "#3", "more", "closed"]);
    }

    #[test]
    fn one_closes_only_if_it_was_seen_open_not_as_a_filter_lets_it_show_again() {
        let listed = |all: &[(u64, Group)]| {
            Queue::Listed(all.iter().map(|(number, group)| entry(*number, *group)).collect(), Rest::default())
        };
        let mut seen = SeenOpen::default();
        assert!(!seen.one_closes(&listed(&[(1, Group::Ready), (2, Group::Fix), (4, Group::Closed)])));
        assert!(!seen.one_closes(&listed(&[(1, Group::Ready)])), "a filter hides the others");
        assert!(!seen.one_closes(&listed(&[(1, Group::Ready), (2, Group::Fix), (4, Group::Closed)])));
        assert!(seen.one_closes(&listed(&[(1, Group::Closed), (2, Group::Fix), (4, Group::Closed)])));
        assert!(!seen.one_closes(&listed(&[(1, Group::Closed), (2, Group::Fix)])), "told once");
        assert!(!seen.one_closes(&Queue::Loading));
        assert!(!seen.one_closes(&listed(&[(2, Group::Closed)])), "another list says nothing of this one");
    }

    #[test]
    fn nothing_closed_is_said_only_once_the_list_is_here() {
        assert_eq!(read(&[], Rest::default(), true, true), ["nothing open", "closed"]);
        assert_eq!(read(&[], Rest::default(), true, false), ["nothing open", "closed", "nothing closed"]);
        let merged = [(4, Group::Closed)];
        assert_eq!(read(&merged, Rest::default(), true, false), ["nothing open", "closed", "#4"]);
    }
}
