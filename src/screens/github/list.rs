//! The list of the GitHub view: pull requests or issues, grouped by what each waits for, with the
//! filter above it, and which project and kind, and whose, are listed.

use std::collections::HashSet;

use icebow_proto::{ForgeAuthor, GitHubKind};
use nsh_core::prelude::*;

use super::{
    empty::{empty_state, quiet},
    heads_in_bar,
    queue::{Entry, EntryId, Queue},
    repos::{Rest, Source},
    standing::{Group, group_name, group_paint},
    state::{Open, is_on_github},
};
use crate::{
    i18n::{Tr, tr, tr_args, tr_string},
    keybindings::{ActionId, current_keybindings},
    timeline,
    ui::{
        GH_READING, GIVES_WAY, GhRow, Icon, NavFocusable, Pick, PickStyle, SegmentedStyle, Size, Variant, button,
        gh_group_head, gh_group_toggle, gh_item_row, gh_search_input, list_ends, note, pick as pick_one, segmented,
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
        .child(view().flex_row().items_center().gap_2().child(search.min_w(px(FILTER_LEAST))).child(author_pick(open)));

    let rows = scroll()
        .flex_1()
        .min_h(px(0.0))
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .fading_edge_length(|| nsh_core::FadingEdge { start: px(12.0), end: px(0.0) })
        .child(
            view()
                .w_full()
                .min_h(relative(1.0))
                .max_w(px(GH_READING))
                .self_center()
                .px_2()
                .pb_3()
                .child(listed(open, chevron)),
        );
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
}

/// The list split into its open items at the top and its merged/closed fold anchored to the bottom.
#[derive(Clone, Default, PartialEq)]
struct Sections {
    open: Vec<Line>,
    closed: Vec<Line>,
}

impl Sections {
    /// The lines of `entries`, which come group by group. The closed ones are there `with_closed`, and
    /// may still be on their way while the list `comes`.
    fn of(entries: Vec<Entry>, rest: Rest, with_closed: bool, comes: bool) -> Self {
        let first_closed = entries.partition_point(|entry| entry.group != Group::Closed);
        let mut entries = entries;
        let closed_entries = entries.split_off(first_closed);
        let mut open = Vec::new();
        if !rest.trouble.is_empty() {
            open.push(Line::Trouble(rest.trouble));
        }
        if entries.is_empty() {
            open.push(Line::NothingOpen);
        }
        for alike in entries.chunk_by(|a, b| a.group == b.group) {
            open.push(Line::Head(alike[0].group, alike.len()));
            open.extend(alike.iter().cloned().map(Box::new).map(Line::Item));
        }
        if rest.more {
            open.push(Line::More);
        }
        let mut closed = vec![Line::Closed];
        if with_closed {
            if closed_entries.is_empty() && !comes {
                closed.push(Line::NothingClosed);
            }
            closed.extend(closed_entries.into_iter().map(Box::new).map(Line::Item));
        }
        Self { open, closed }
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
    let sections = computed(move || match queue.get() {
        Queue::Listed(entries, rest) => Sections::of(entries, rest, open.shows_closed(), comes.get()),
        Queue::Loading | Queue::Failed(_) => Sections::default(),
    });
    dynamic(move || match shows.get() {
        Shows::Loading => quiet(tr("app.screens_github.loading_from_github")),
        Shows::SignedOut => not_connected(open),
        Shows::Failed(why) if why.is_empty() => quiet(tr("app.screens_github.could_not_load_github_items")),
        Shows::Failed(why) => quiet(SharedString::from(why)),
        Shows::Rows => untracked(|| {
            let line = move |line: ReadSignal<Line>, _: ReadSignal<usize>| line_view(open, line, comes, chevron);
            let open_lines = move || sections.with(|s| s.open.clone());
            let closed_lines = move || sections.with(|s| s.closed.clone());
            list_ends(
                view().w_full().min_w(px(0.0)).child(each(open_lines, Line::key, line)),
                view().w_full().min_w(px(0.0)).child(each(closed_lines, Line::key, line)),
            )
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .into_element()
        }),
    })
}

/// Unfolds the merged and closed ones as one of the open ones listed joins them, so that what was
/// just merged is seen to be. Runs in the GitHub overlay root so narrow windows still catch a merge
/// while the list pane is unmounted behind the detail view.
pub(super) fn unfold_as_one_closes(open: Open) {
    let queue = computed(move || open.queue());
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
            gh_group_head(group_name(group), group_paint(group), count).into_element()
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
                if open.kind() == GitHubKind::Issue { tr("app.github_list.closed") } else { group_name(Group::Closed) }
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

/// The least the project picker gives way to beside the kinds: enough of a name to tell it by.
const PROJECT_LEAST: f32 = 96.0;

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
        .child(
            view()
                .when(!fill, |v| v.flex_shrink_0())
                .when(fill, |v| v.flex_grow(1.0).flex_shrink(1.0).min_w(px(0.0)))
                .child(tabs),
        )
}

/// The least the filter gives way to beside whose are listed: enough to read what is typed.
const FILTER_LEAST: f32 = 112.0;

/// What [`author_pick`] calls one's own, as no login can be.
const ME: &str = "@me";

/// Whose are listed: everyone's, one's own, or those of one of the others.
fn author_pick(open: Open) -> impl IntoElement {
    let others = computed(move || open.others());
    let all = move || {
        let pick = |key: &str, name: SharedString| Pick { key: key.to_owned().into(), name, about: "".into() };
        let first = [pick("", tr("app.screens_github.all_authors")), pick(ME, tr("app.screens_github.me"))];
        let others = others
            .with(|others| others.iter().map(|login| pick(login, format!("@{login}").into())).collect::<Vec<_>>());
        first.into_iter().chain(others).collect()
    };
    let chosen = move || match open.author() {
        None => "".into(),
        Some(ForgeAuthor::Me) => ME.into(),
        Some(ForgeAuthor::Login(login)) => login.into(),
    };
    let choose = move |key: &SharedString| {
        open.set_author(match key.as_str() {
            "" => None,
            ME => Some(ForgeAuthor::Me),
            login => Some(ForgeAuthor::Login(login.to_owned())),
        });
    };
    view().min_w(px(0.0)).flex_shrink(GIVES_WAY).test_id("github-author").child(pick_one(
        PickStyle::Standard,
        || tr("app.screens_github.author"),
        all,
        chosen,
        || false,
        choose,
    ))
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
            view().min_w(px(PROJECT_LEAST)).flex_shrink(GIVES_WAY).child(pick_one(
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

    /// `(open, closed)` sections as each line would be read out.
    fn read(entries: &[(u64, Group)], rest: Rest, with_closed: bool, comes: bool) -> (Vec<String>, Vec<String>) {
        let entries = entries.iter().map(|(number, group)| entry(*number, *group)).collect();
        let Sections { open, closed } = Sections::of(entries, rest, with_closed, comes);
        let said = |line: Line| match line {
            Line::Trouble(why) => why,
            Line::Head(group, count) => format!("{group:?} {count}"),
            Line::Item(entry) => format!("#{}", entry.number),
            Line::NothingOpen => "nothing open".into(),
            Line::More => "more".into(),
            Line::Closed => "closed".into(),
            Line::NothingClosed => "nothing closed".into(),
        };
        (open.into_iter().map(said).collect(), closed.into_iter().map(said).collect())
    }

    #[test]
    fn each_group_is_headed_by_its_count_and_the_closed_ones_stay_folded_until_asked_for() {
        let all = [(1, Group::Ready), (2, Group::Ready), (3, Group::Fix), (4, Group::Closed)];
        let open = ["Ready 2", "#1", "#2", "Fix 1", "#3"];
        assert_eq!(
            read(&all, Rest::default(), false, false),
            (open.iter().map(|s| (*s).into()).collect(), vec!["closed".into()])
        );
        assert_eq!(
            read(&all, Rest::default(), true, false),
            (open.iter().map(|s| (*s).into()).collect(), vec!["closed".into(), "#4".into()])
        );
        let rest = Rest { trouble: "studio is offline".into(), more: true };
        assert_eq!(
            read(&all[2..3], rest, false, false),
            (vec!["studio is offline".into(), "Fix 1".into(), "#3".into(), "more".into()], vec!["closed".into()])
        );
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
        assert_eq!(read(&[], Rest::default(), true, true), (vec!["nothing open".into()], vec!["closed".into()]));
        assert_eq!(
            read(&[], Rest::default(), true, false),
            (vec!["nothing open".into()], vec!["closed".into(), "nothing closed".into()])
        );
        let merged = [(4, Group::Closed)];
        assert_eq!(
            read(&merged, Rest::default(), true, false),
            (vec!["nothing open".into()], vec!["closed".into(), "#4".into()])
        );
    }

    #[test]
    fn all_projects_fits_beside_kind_tabs_in_the_tablet_list_header() {
        use icebow_client::{Link, Update};
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;

        use crate::i18n::{AppLanguage, translations};

        #[component]
        fn HeaderHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-gh-header-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            host.hear_for_test(Update::Link(Link::Connected));
            host.hear_for_test(Update::Projects(vec![
                super::super::tests::test_project("p1", "nsh", "ada/nsh"),
                super::super::tests::test_project("p2", "icebow", "ada/icebow"),
            ]));
            let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
            open.open_default();

            let switchers = AppLanguage::ALL
                .into_iter()
                .filter(|lang| *lang != AppLanguage::System)
                .map(|lang| {
                    button(Variant::Default, Size::Sm, lang.key())
                        .test_id(lang.key())
                        .on_press(move || set_locale(lang.locale()))
                })
                .collect::<Vec<_>>();

            view()
                .flex_1()
                .child(view().flex_row().child(switchers))
                .child(view().w(px(super::super::LIST)).px_3().test_id("pane-header").child(heads(open, true)))
                .child(view().w(px(800.0)).px_3().test_id("wide-header").child(heads(open, true)))
        }

        let mut config = EngineConfig::new(Root::of::<HeaderHarness>().translations(translations()));
        config.environment.os = Os::Ios;
        config.viewport = ViewportSize::new(Points(820.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:en").unwrap();

        let dict = translations();
        for lang in AppLanguage::ALL.into_iter().filter(|lang| *lang != AppLanguage::System) {
            app.press(&format!("id:{}", lang.key())).unwrap();
            let all_projects = dict.translate(lang.key(), "github.all_projects", &[]);
            let project = dict.translate(lang.key(), "app.files_changes.project", &[]);
            let sel = format!("label:{project}: {all_projects}");
            app.wait_for(&format!("id:pane-header >> {sel}")).unwrap();
            app.wait_for(&format!("id:wide-header >> {sel}")).unwrap();
            let in_pane =
                app.screen().layout(&format!("id:pane-header >> {sel}")).unwrap().unwrap().bounds.size.width.0;
            let natural =
                app.screen().layout(&format!("id:wide-header >> {sel}")).unwrap().unwrap().bounds.size.width.0;
            if lang == AppLanguage::Es {
                // "Todos los proyectos" is 19 characters, so it still trims slightly in 340pt,
                // but shortening "Pull requests" to "PR" keeps it well above the 96pt floor.
                assert!(
                    in_pane >= 150.0,
                    "es: 'Todos los proyectos' was squeezed too far ({in_pane:.1}pt vs {natural:.1}pt natural)",
                );
            } else {
                assert!(
                    (natural - in_pane).abs() <= 0.5,
                    "{}: 'All projects' shrank in the 340pt header ({in_pane:.1}pt vs {natural:.1}pt natural)",
                    lang.key(),
                );
            }
        }
    }
}
