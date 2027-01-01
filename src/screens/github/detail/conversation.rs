//! What is said of a pull request or an issue: its description, the sessions on it, the comments on
//! its lines still to be settled, and the talk below, with a place to join in.

use icebow_proto::{Call, GitHubComment, PullDetail, ReviewThread, SessionId, SessionState};
use nsh_core::prelude::*;

use super::{
    super::{
        markdown::{Pictures, display_body, gh_markdown},
        sessions::is_worker,
        standing::AtIt,
    },
    shown::Shown,
};
use crate::{
    host::{ForgeAct, Host},
    i18n::{tr, tr_args},
    timeline,
    ui::{
        GH_SESSION_GAP, LiveText, ReviewThreadEntry, STRONG, Type, gh_comment_card, gh_comment_composer, gh_folding,
        gh_meta_pill, gh_review_thread_card, gh_section_toggle, gh_session_row, gh_sessions_tray, label, mono,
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

/// The sessions linked to a pull request, kept in sight over its foot whichever tab shows, unless a
/// keyboard leaves little room.
pub(super) fn sessions_over_foot(host: Host, shown: Shown, linked: Memo<Vec<SessionId>>) -> impl IntoElement {
    let rows = rows_of(host, linked);
    when(
        move || rows.with(|rows| !rows.is_empty()) && keyboard_height().0 == 0.0,
        // For the arrow keys they come after all that the tabs hold, as they are under it.
        move || gh_sessions_tray(list_of(shown, rows, 50)),
    )
}

/// The sessions linked to an issue, each opened when pressed.
pub(super) fn session_rows(host: Host, shown: Shown, linked: Memo<Vec<SessionId>>) -> impl IntoElement {
    let rows = rows_of(host, linked);
    when(move || rows.with(|rows| !rows.is_empty()), move || list_of(shown, rows, 10))
}

/// Those of `linked` a person would carry on in: first what waits for them, then what is at work.
fn rows_of(host: Host, linked: Memo<Vec<SessionId>>) -> Memo<Vec<SessionRow>> {
    computed(move || {
        let linked = linked.get();
        host.with_sessions(|all| {
            let row = |id: &SessionId| {
                let known = all.iter().find(|session| session.id == *id);
                known.is_none_or(is_worker).then(|| SessionRow {
                    title: known.map(|s| s.title.clone()).filter(|t| !t.trim().is_empty()),
                    at_it: known.and_then(|s| match s.state {
                        SessionState::Waiting => Some(AtIt::Asks),
                        SessionState::Running => Some(AtIt::Works),
                        SessionState::Done | SessionState::Stopped => None,
                    }),
                    id: id.clone(),
                })
            };
            let mut rows: Vec<_> = linked.iter().filter_map(row).collect();
            rows.sort_by_key(|row| match row.at_it {
                Some(AtIt::Asks) => 0,
                Some(AtIt::Works) => 1,
                None => 2,
            });
            rows
        })
    })
}

/// `order` is where the first of `rows` comes for the arrow keys.
fn list_of(shown: Shown, rows: Memo<Vec<SessionRow>>, order: u16) -> View {
    view().gap(px(GH_SESSION_GAP)).child(each(
        move || rows.get(),
        |row| row.id.clone(),
        move |row: ReadSignal<SessionRow>, at: ReadSignal<usize>| {
            dynamic(move || {
                let SessionRow { id, title, at_it } = row.get();
                let order = order + at.get().min(9) as u16;
                let title = SharedString::from(title.unwrap_or_else(|| id.0.clone()));
                let id = stored(id);
                let stands = at_it.map(|at_it| (at_it.says(), at_it.paint()));
                gh_session_row(title, stands, at_it == Some(AtIt::Works), order, move || {
                    shown.open(&id.get());
                })
            })
        },
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionRow {
    id: SessionId,
    title: Option<String>,
    at_it: Option<AtIt>,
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

#[cfg(test)]
mod tests {
    use icebow_client::Update;
    use icebow_proto::{GitHubDetail, GitHubKind, Mergeability, ProjectId, PullSummary, SessionSummary};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::*;
    use crate::{
        screens::github::{
            detail::item_detail_view,
            pulls_tests::session,
            state::{DetailMode, Open},
        },
        stage::{Presentation, SurfaceContext},
        ui::{Size, Variant, button},
    };

    /// The row of the session at work on a pull request goes to it, so the steps are only what the pull
    /// request itself waits for. It stays right over them, whichever tab shows.
    #[test]
    fn a_pull_request_leaves_opening_its_session_to_the_row_of_that_session() {
        #[component]
        fn SessionAtWorkHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-gh-at-work-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
            let at_it = SessionId("w1".into());
            host.hear_for_test(Update::Sessions(vec![SessionSummary {
                id: at_it.clone(),
                state: SessionState::Running,
                ..session()
            }]));
            let pull = PullDetail {
                summary: PullSummary {
                    number: 12,
                    title: "Hold the tide".into(),
                    state: "open".into(),
                    head_sha: "b59ac7a1234567".into(),
                    mergeable: Mergeability::Mergeable,
                    linked_sessions: vec![at_it.clone()],
                    ..PullSummary::default()
                },
                ..PullDetail::default()
            };
            let detail = computed(move || Some(GitHubDetail::Pull(Box::new(pull.clone()))));
            let loading = computed(|| false);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let at_it = at_it.clone();
                view().flex_1().child(text(move || format!("went:{}", desk.is_open(&host, &at_it)))).child(
                    item_detail_view(
                        host,
                        DetailMode::Browser(open),
                        ProjectId("p1".into()),
                        GitHubKind::PullRequest,
                        12,
                        detail,
                        loading,
                    ),
                )
            })
        }

        let mut config = EngineConfig::new(Root::of::<SessionAtWorkHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(760.0), Points(680.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:Merge PR").unwrap();
        assert_eq!(app.screen().count("text:Open session").unwrap(), 0, "the row of the session opens it");
        let row = "label:/^Open session Tide parser, /";
        for tab in ["Checks", "Files", "Conversation"] {
            app.press(&format!("text:{tab}")).unwrap();
            app.wait_for(row).unwrap();
            let bounds = |what: &str| app.screen().layout(what).unwrap().expect(what).bounds;
            let (body, row, foot) = (bounds("id:gh-pr-tabs-body"), bounds(row), bounds("id:gh-detail-foot"));
            assert!(row.origin.y.0 >= body.origin.y.0 + body.size.height.0, "{tab}: the row scrolls with the tab");
            assert!(row.origin.y.0 + row.size.height.0 <= foot.origin.y.0, "{tab}: the row is over the steps");
        }
        app.wait_for("text:went:false").unwrap();
        app.press(row).unwrap();
        app.wait_for("text:went:true").unwrap();
    }

    /// A pull request with up to five sessions linked to it, docked or in its list.
    #[component]
    fn TrayHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-tray-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let known = |id: &str, title: &str, state| SessionSummary {
            id: SessionId(id.into()),
            title: title.into(),
            state,
            ..session()
        };
        let helper = icebow_proto::SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId("runs".into()),
            parent_host: None,
            access: Default::default(),
            model: None,
            effort: None,
        };
        host.hear_for_test(Update::Sessions(vec![
            known("rests", "Rests", SessionState::Done),
            known("runs", "Runs", SessionState::Running),
            known("asks", "Asks", SessionState::Waiting),
            SessionSummary { archived: true, ..known("gone", "Put away", SessionState::Done) },
            SessionSummary { role: Some(helper), ..known("helps", "Helps", SessionState::Running) },
        ]));
        let linked = signal(vec!["rests", "runs", "gone", "helps", "asks"]);
        let detail = computed(move || {
            let summary = PullSummary {
                number: 12,
                title: "Hold the tide".into(),
                state: "open".into(),
                head_sha: "b59ac7a1234567".into(),
                mergeable: Mergeability::Mergeable,
                linked_sessions: linked.get().into_iter().map(|id| SessionId(id.into())).collect(),
                ..PullSummary::default()
            };
            Some(GitHubDetail::Pull(Box::new(PullDetail { summary, ..PullDetail::default() })))
        });
        let ctx = SurfaceContext {
            stage: desk.stage(),
            presentation: computed(|| Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: crate::ui::LineField::named("stage-test", "Stage test"),
        };
        let docked = signal(false);
        let links = move |says: &'static str, to: &'static [&'static str]| {
            button(Variant::Default, Size::Sm, says).on_press(move || linked.set(to.to_vec()))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let tools = view()
                .flex_row()
                .child(links("Turn around", &["asks", "helps", "gone", "runs", "rests"]))
                .child(links("Link one", &["rests"]))
                .child(links("Link those gone", &["gone", "helps"]))
                .child(button(Variant::Default, Size::Sm, "Dock").on_press(move || docked.set(true)));
            view().flex_1().child(tools).child(dynamic(move || {
                let mode = if docked.get() { DetailMode::Stage(desk, ctx) } else { DetailMode::Browser(open) };
                let at = ProjectId("p1".into());
                untracked(|| item_detail_view(host, mode, at, GitHubKind::PullRequest, 12, detail, computed(|| false)))
            }))
        })
    }

    fn tray_app() -> Headless {
        let mut config = EngineConfig::new(Root::of::<TrayHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(760.0), Points(680.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for(TRAY).unwrap();
        app
    }

    const TRAY: &str = "id:gh-sessions-tray";
    const GONE: std::time::Duration = std::time::Duration::from_secs(2);

    fn row(title: &str) -> String {
        format!("label:/^Open session {title}/")
    }

    fn bounds(app: &Headless, what: &str) -> Bounds<Points> {
        app.screen().layout(what).unwrap().unwrap_or_else(|| panic!("{what} is laid out nowhere")).bounds
    }

    #[test]
    fn of_the_sessions_linked_what_waits_for_the_person_comes_first_and_none_put_away_or_helping() {
        let mut app = tray_app();
        let top = |title| bounds(&app, &row(title)).origin.y.0;
        assert!(top("Asks") < top("Runs") && top("Runs") < top("Rests"));
        for hidden in ["Put away", "Helps"] {
            assert_eq!(app.screen().count(&row(hidden)).unwrap(), 0, "{hidden}");
        }

        app.press("text:Link those gone").unwrap();
        app.wait_for_gone(TRAY, GONE).unwrap();
    }

    #[test]
    fn the_sessions_take_little_room_and_stand_in_line_with_the_steps() {
        let mut app = tray_app();
        let tall = |app: &Headless| bounds(app, TRAY).size.height.0;
        let third = bounds(&app, &row("Rests"));
        let end = bounds(&app, TRAY).origin.y.0 + tall(&app);
        assert!(third.origin.y.0 < end && end < third.origin.y.0 + third.size.height.0, "the third shows in part");

        app.press("text:Link one").unwrap();
        app.wait_for_gone(&row("Asks"), GONE).unwrap();
        let one = bounds(&app, &row("Rests")).size.height.0;
        assert!(tall(&app) <= one + 2.0 * 8.0 + 1.0, "no taller than what it holds: {}", tall(&app));

        let in_line = |app: &Headless| {
            let (row, step) =
                (bounds(app, &row("Rests")), bounds(app, "id:gh-detail-foot >> role:button[/^Merge PR/]"));
            assert_eq!(row.origin.x, step.origin.x);
        };
        in_line(&app);
        app.press("text:Dock").unwrap();
        app.wait_for(TRAY).unwrap();
        in_line(&app);
    }

    /// Each look at the pull request may tell the sessions in another order, the last active first.
    #[test]
    fn the_sessions_stay_where_they_were_scrolled_to_as_their_order_or_the_window_changes() {
        let mut app = tray_app();
        let ids = |app: &Headless| {
            [TRAY.to_owned(), row("Asks"), row("Runs"), row("Rests")].map(|what| app.screen().id(&what).unwrap())
        };
        let before = ids(&app);
        app.press("text:Turn around").unwrap();
        app.set_viewport(ViewportSize::new(Points(700.0), Points(640.0))).unwrap();
        app.settle();
        assert_eq!(ids(&app), before);
    }
}
