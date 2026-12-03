//! What an open session made, runs and was given. One button at the top right lists them (a
//! popover on a computer, a sheet on a touch screen), each opening the view that shows it; what
//! runs now also shows beside where the session runs, under the Line, until it ends.

use std::time::Duration;

use gannet_proto::{Changes, Ci, CiState, GitHubKind, GitHubLink, PrWatchState, SessionId, SessionSummary, Task};
use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::{prelude::*, time::unix_ms};

use super::{background, github};
use crate::{
    host::Host,
    timeline,
    ui::{
        BarButton, Corner, Icon, Running, Type, corner, dialog_frame, icon_of, label, listed, pull_request_chip,
        running_chip, small_icon_button,
    },
};

/// What the button, its list and its sheet are called.
const NAME: &str = "Results";
const TICKS: Duration = Duration::from_secs(1);
const WIDE: f32 = 300.0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    Changes,
    Files,
    Checks,
    GitHubLink(GitHubKind, u64, String),
    PrAutoWake,
    Background,
    Attached,
}

impl Kind {
    fn name(&self) -> &'static str {
        match self {
            Kind::Changes => "Changes",
            Kind::Files => "Files",
            Kind::Checks => "Checks",
            Kind::GitHubLink(GitHubKind::Issue, ..) => "Issue",
            Kind::GitHubLink(..) => "Pull request",
            Kind::PrAutoWake => "PR auto-wake",
            Kind::Background => "Background",
            Kind::Attached => "Attached",
        }
    }

    fn glyph(&self) -> Icon {
        match self {
            Kind::Changes => Icon::Changes,
            Kind::Files => Icon::File,
            Kind::Checks => Icon::Branch,
            Kind::GitHubLink(GitHubKind::Issue, ..) => Icon::Issue,
            Kind::GitHubLink(..) => Icon::PullRequest,
            Kind::PrAutoWake => Icon::Eye,
            Kind::Background => Icon::Terminal,
            Kind::Attached => Icon::Attach,
        }
    }

    /// Checks open on the forge, in the browser; the rest in Gannet.
    fn leaves(&self) -> bool {
        *self == Kind::Checks
    }
}

/// One line of the list: what it is, what it says of it, whether it is under way, and (checks)
/// whether their pull request is merged.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    kind: Kind,
    says: String,
    live: bool,
    merged: bool,
}

fn link_says(link: &GitHubLink) -> String {
    if link.title.is_empty() {
        format!("#{} \u{b7} {}", link.number, link.state)
    } else {
        format!("#{} {}", link.number, link.title)
    }
}

fn pr_watch_says(watch: &PrWatchState) -> String {
    if watch.auto_wake { format!("On (PR #{})", watch.number) } else { format!("Off (PR #{})", watch.number) }
}

/// The session's lines, in an order that stays: what it changed and handed over first, what it
/// was given last; one only when there is something to say.
fn rows(session: &SessionSummary) -> Vec<Row> {
    let row = |kind, says: String, live| Row { kind, says, live, merged: false };
    let changes =
        session.changes.as_ref().map(|changes| row(Kind::Changes, files_of(changes, session.projects.len()), false));
    let handed =
        session.handed.as_ref().map(|handed| row(Kind::Files, format!("{} to save", file_count(handed.files)), false));
    let checks = session.ci.as_ref().and_then(|ci| {
        let line = row(Kind::Checks, checks_say(ci)?, ci.state == CiState::Running);
        Some(Row { merged: ci.state == CiState::Merged, ..line })
    });
    let links: Vec<Row> = session
        .links
        .iter()
        .map(|link| Row {
            kind: Kind::GitHubLink(link.kind, link.number, link.repo.clone()),
            says: link_says(link),
            live: false,
            merged: link.state.eq_ignore_ascii_case("merged"),
        })
        .collect();
    let pr_watch = session.pr_watch.as_ref().map(|watch| row(Kind::PrAutoWake, pr_watch_says(watch), watch.auto_wake));
    let live = session.tasks.iter().any(timeline::live);
    let background = tasks_say(&session.tasks).map(|says| row(Kind::Background, says, live));
    let attached = session.attached.as_ref().map(|attached| row(Kind::Attached, file_count(attached.files), false));
    let mut all: Vec<Row> = [changes, handed, checks].into_iter().flatten().collect();
    all.extend(links);
    all.extend([pr_watch, background, attached].into_iter().flatten());
    all
}

fn holds(session: &SessionSummary) -> bool {
    !rows(session).is_empty()
}

pub(super) fn file_count(count: u32) -> String {
    if count == 1 { "1 file".to_owned() } else { format!("{count} files") }
}

fn files_of(changes: &Changes, projects: usize) -> String {
    let files = file_count(changes.files);
    match changes.projects.as_slice() {
        [only] if projects > 1 => format!("{files} in {only}"),
        several if several.len() < projects && !several.is_empty() => format!("{files} in {} projects", several.len()),
        _ => files,
    }
}

/// What the Changes view says of them, under its name.
pub(super) fn files_in(changes: &Changes) -> SharedString {
    let files = file_count(changes.files);
    match changes.projects.as_slice() {
        [] => files.into(),
        [only] => format!("{files} \u{b7} {only}").into(),
        several => format!("{files} \u{b7} {} projects", several.len()).into(),
    }
}

fn checks_say(ci: &Ci) -> Option<String> {
    let state = match ci.state {
        CiState::Running => "Running",
        CiState::Passed => "Passed",
        CiState::Failed => "Failed",
        CiState::Merged => "Merged",
        CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => return None,
    };
    Some(match &ci.pr {
        Some(pr) => format!("PR #{} \u{b7} {state}", pr.number),
        None => state.to_owned(),
    })
}

fn tasks_say(tasks: &[Task]) -> Option<String> {
    match tasks {
        [] => None,
        [one] => Some(format!("{} \u{b7} {}", background::how(one), one.name)),
        several => {
            let running = several.iter().filter(|task| timeline::live(task)).count();
            let parts = [(running, "running"), (several.len() - running, "ended")];
            let said: Vec<String> =
                parts.iter().filter(|(count, _)| *count > 0).map(|(count, what)| format!("{count} {what}")).collect();
            Some(said.join(" \u{b7} "))
        }
    }
}

/// What the chip under the Line says while tasks run: the one by its name, several by how many.
fn running_says(tasks: &[Task]) -> Option<String> {
    let live: Vec<&Task> = tasks.iter().filter(|task| timeline::live(task)).collect();
    Some(match live.as_slice() {
        [] => return None,
        [one] if one.name.is_empty() => "Running".to_owned(),
        [one] => one.name.clone(),
        many => format!("{} running", many.len()),
    })
}

/// How long the chip under the Line says they have run: since the first of them began.
fn running_for(tasks: &[Task], now_ms: u64) -> Option<String> {
    let live = tasks.iter().filter(|task| timeline::live(task));
    let since = live.map(|task| task.since_ms).filter(|since| *since > 0).min()?;
    Some(timeline::lasted(now_ms.saturating_sub(since)))
}

fn checks_running(ci: &Ci) -> String {
    match &ci.pr {
        Some(pr) => format!("PR #{} \u{b7} Running", pr.number),
        None => "Checks running".to_owned(),
    }
}

fn address(ci: &Ci) -> String {
    ci.pr.as_ref().map_or_else(|| ci.url.clone(), |pr| pr.url.clone())
}

fn open_checks(ci: Option<&Ci>) {
    if let Some(url) = ci.map(address).filter(|url| !url.is_empty()) {
        drop(open_url(url));
    }
}

fn open(host: Host, gh: github::Open, session: &SessionSummary, kind: &Kind) {
    match kind {
        Kind::Changes => host.open_changes(&session.id),
        Kind::Files => host.open_files(&session.id, false),
        Kind::Checks => open_checks(session.ci.as_ref()),
        Kind::GitHubLink(gh_kind, number, repo) => {
            if let Some(link) =
                session.links.iter().find(|l| l.kind == *gh_kind && l.number == *number && l.repo == *repo)
            {
                github::open_link(host, gh, link);
            }
        }
        Kind::PrAutoWake => {
            let currently = session.pr_watch.as_ref().is_some_and(|w| w.auto_wake);
            github::toggle_auto_wake(host, &session.id, !currently);
        }
        Kind::Background => host.open_background(&session.id),
        Kind::Attached => host.open_files(&session.id, true),
    }
}

/// The lines of the session `of`; `on_open` runs as one opens what it names.
fn lines(
    host: Host,
    gh: github::Open,
    of: impl Fn() -> Option<SessionId> + Copy + 'static,
    on_open: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let session = move || of().and_then(|id| host.session(&id));
    let all = move || session().map(|session| rows(&session)).unwrap_or_default();
    let line = move |row: ReadSignal<Row>, _| {
        let (kind, merged) = row.with_untracked(|row| (row.kind.clone(), row.merged));
        let says = move || SharedString::from(row.with(|row| row.says.clone()));
        let live = move || row.with(|row| row.live);
        let glyph = if kind.leaves() { Icon::External } else { Icon::ChevronRight };
        let end = view().text_color(|| theme().muted_foreground).child(icon_of(move || glyph, 14.0));
        let kind_label = kind.name();
        let kind_glyph = kind.glyph();
        let kind_press = kind.clone();
        nsh_base::button()
            .rounded(|| corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .accessibility_label(move || Some(SharedString::from(format!("{kind_label}, {}", says()))))
            .on_press(move || {
                if let Some(session) = untracked(session) {
                    if kind_press != Kind::PrAutoWake {
                        on_open();
                    }
                    open(host, gh, &session, &kind_press);
                }
            })
            .child(listed(if merged { Icon::Merged } else { kind_glyph }, kind_label, says, live, end))
            .into_element()
    };
    view().gap_1().test_id("results").child(each(all, |row: &Row| (row.kind.clone(), row.merged), line))
}

/// The button in a computer's bar, while the open session has something to list: it opens the
/// list under it, as Gannet's other popovers do (the session stays uncovered and its Line keeps
/// the keyboard), and a line pressed closes it as its view opens.
pub(super) fn button(host: impl Fn() -> Host + Copy + 'static, gh: github::Open) -> impl IntoElement {
    let session = move || host().open_session();
    let shown = computed(move || session().is_some_and(|session| holds(&session)));
    when(
        move || shown.get(),
        move || {
            let open = signal(false);
            let of = move || session().map(|session| session.id);
            let list = move || {
                view()
                    .w(px(WIDE))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .child(label(NAME, Type::Meta).px_2().py_1p5().text_color(|| theme().muted_foreground))
                    .child(lines(host(), gh, of, move || open.set(false)))
            };
            let trigger = small_icon_button(Icon::Tray, || NAME.into()).test_id("open-results");
            popover()
                .open(move || Some(open.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(opened, _) = event {
                        open.set(*opened);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(px(8.0))
                .margin(px(8.0))
                .trigger(trigger)
                .child(dynamic(list))
        },
    )
}

/// The button in the system's bar over a session (phones and tablets), while `session` has
/// something to list.
pub(super) fn bar_button(session: impl Fn() -> Option<(Host, SessionId)> + Copy + 'static) -> BarButton {
    let open = move || {
        if let Some((host, id)) = session() {
            host.open_tray(&id);
        }
    };
    BarButton::new("open-results", Icon::Tray, "tray.full", || NAME.into(), open).shown_when(move || {
        session().is_some_and(|(host, id)| host.session(&id).is_some_and(|session| holds(&session)))
    })
}

/// The list as a sheet (touch screens), which a line pressed closes as its view opens.
pub(super) fn sheet(host: Host, gh: github::Open) -> impl IntoElement {
    when(
        move || !is_desktop() && host.tray().is_some(),
        move || {
            let title = move || {
                let session = host.tray().and_then(|id| host.session(&id));
                SharedString::from(session.map(|session| session.title).unwrap_or_default())
            };
            let body = view().px(px(16.0)).pt_3().pb_1().child(lines(
                host,
                gh,
                move || host.tray(),
                move || host.close_tray(),
            ));
            dialog_frame(NAME, title, move || host.close_tray(), body)
        },
    )
}

/// What runs now, beside where the session runs: the tasks its agent left running in the
/// background, which open in Background Tasks, and the checks of a push, which open where they run.
/// The pull request the session works on: the last one linked to it, or else the one whose checks
/// it pushed.
fn pull_request(session: &SessionSummary) -> Option<GitHubLink> {
    let linked = session.links.iter().rev().find(|link| link.kind == GitHubKind::PullRequest).cloned();
    linked.or_else(|| {
        let pr = session.ci.as_ref()?.pr.as_ref()?;
        Some(GitHubLink {
            kind: GitHubKind::PullRequest,
            number: pr.number,
            title: String::new(),
            url: pr.url.clone(),
            state: String::new(),
            repo: String::new(),
            head_sha: None,
            draft: false,
        })
    })
}

pub(super) fn running(host: Host, gh: github::Open, id: SessionId) -> impl IntoElement {
    let id = stored(id);
    let of = move || host.session(&id.get());
    let tasks = computed(move || of().map(|session| session.tasks).unwrap_or_default());
    let background = when(
        move || tasks.with(|tasks| tasks.iter().any(timeline::live)),
        move || {
            let now = signal(unix_ms());
            spawn(async move {
                loop {
                    timer(TICKS).await;
                    now.set(unix_ms());
                }
            });
            let says = move || SharedString::from(tasks.with(|tasks| running_says(tasks)).unwrap_or_default());
            let lasted = move || tasks.with(|tasks| running_for(tasks, now.get() as u64)).map(SharedString::from);
            running_chip(Running::Task, "In the background", says, lasted)
                .test_id("in-background")
                .on_press(move || host.open_background(&id.get()))
        },
    );
    let ci = computed(move || of().and_then(|session| session.ci).filter(|ci| ci.state == CiState::Running));
    let pr = computed(move || of().as_ref().and_then(pull_request));
    let open_pr = move || {
        if let Some(link) = pr.get_untracked() {
            github::open_link(host, gh, &link);
        }
    };
    let checks = when(
        move || ci.with(Option::is_some),
        move || {
            let says = move || SharedString::from(ci.with(|ci| ci.as_ref().map(checks_running)).unwrap_or_default());
            running_chip(Running::Checks, "Checks", says, || None).on_press(move || {
                if pr.with_untracked(Option::is_some) {
                    open_pr();
                } else {
                    ci.with_untracked(|ci| open_checks(ci.as_ref()));
                }
            })
        },
    );
    let quiet_pr = when(
        move || ci.with(Option::is_none) && pr.with(Option::is_some),
        move || {
            let says = move || {
                SharedString::from(pr.with(|pr| pr.as_ref().map(|pr| format!("PR #{}", pr.number))).unwrap_or_default())
            };
            pull_request_chip(says).test_id("open-pull-request").on_press(open_pr)
        },
    );
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_x_2()
        .child(background)
        .child(checks)
        .child(quiet_pr)
}

#[cfg(test)]
mod tests {
    use gannet_proto::{Handed, PullRequest, SessionState, TaskState};

    use super::*;

    fn session() -> SessionSummary {
        SessionSummary {
            id: SessionId("w1".into()),
            title: "Tide parser".into(),
            asked: None,
            projects: vec!["tide-tables".into()],
            state: SessionState::Done,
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
            agents: Vec::new(),
            since_ms: 0,
            turns: 0,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            pr_watch: None,
            paused: None,
        }
    }

    fn task(id: &str, name: &str, state: TaskState, since_ms: u64) -> Task {
        let (kind, says, ended_ms, can_stop) = (String::new(), String::new(), 0, true);
        Task { id: id.into(), name: name.into(), kind, state, says, since_ms, ended_ms, can_stop }
    }

    fn ci(state: CiState, pr: Option<u64>) -> Ci {
        let pr = pr.map(|number| PullRequest { number, url: format!("https://example.com/pull/{number}") });
        let (branch, commit, failed, url) = ("main".into(), "abc1234".into(), Vec::new(), String::new());
        Ci { state, branch, commit, failed, url, since_ms: 0, pr }
    }

    #[test]
    fn a_session_lists_what_it_made_ran_and_was_given_in_an_order_that_stays() {
        let mut session = session();
        assert!(rows(&session).is_empty(), "nothing to list, so no button");
        session.attached = Some(Handed { files: 1, bytes: 10 });
        session.tasks =
            vec![task("b1", "npm run dev", TaskState::Running, 1), task("b2", "Build", TaskState::Completed, 1)];
        session.ci = Some(ci(CiState::Passed, Some(12)));
        session.handed = Some(Handed { files: 2, bytes: 10 });
        session.changes = Some(Changes { turn: 3, files: 4, projects: vec!["tide-tables".into()] });
        let said: Vec<(&str, String, bool)> =
            rows(&session).into_iter().map(|row| (row.kind.name(), row.says, row.live)).collect();
        assert_eq!(
            said,
            [
                ("Changes", "4 files".to_owned(), false),
                ("Files", "2 files to save".to_owned(), false),
                ("Checks", "PR #12 \u{b7} Passed".to_owned(), false),
                ("Background", "1 running \u{b7} 1 ended".to_owned(), true),
                ("Attached", "1 file".to_owned(), false),
            ]
        );
    }

    #[test]
    fn checks_are_listed_once_they_run_and_not_while_only_offered() {
        let mut session = session();
        session.ci = Some(ci(CiState::Offered, None));
        assert!(rows(&session).is_empty());
        session.ci = Some(ci(CiState::Running, None));
        assert_eq!(rows(&session)[0].says, "Running");
        assert!(rows(&session)[0].live);
        session.ci = Some(ci(CiState::Merged, Some(12)));
        assert_eq!((rows(&session)[0].says.as_str(), rows(&session)[0].merged), ("PR #12 \u{b7} Merged", true));
        assert_eq!(checks_running(&ci(CiState::Running, None)), "Checks running");
        assert_eq!(checks_running(&ci(CiState::Running, Some(7))), "PR #7 \u{b7} Running");
    }

    #[test]
    fn the_pull_request_under_the_line_is_the_last_linked_or_else_the_one_checked() {
        let mut session = session();
        assert_eq!(pull_request(&session), None);
        session.ci = Some(ci(CiState::Passed, Some(7)));
        assert_eq!(
            pull_request(&session).map(|pr| (pr.number, pr.url)),
            Some((7, "https://example.com/pull/7".into()))
        );
        let link = |kind, number| GitHubLink {
            kind,
            number,
            title: String::new(),
            url: String::new(),
            state: "open".into(),
            repo: "o/r".into(),
            head_sha: None,
            draft: false,
        };
        session.links =
            vec![link(GitHubKind::PullRequest, 67), link(GitHubKind::PullRequest, 68), link(GitHubKind::Issue, 9)];
        assert_eq!(pull_request(&session).map(|pr| pr.number), Some(68));
    }

    #[test]
    fn one_task_is_named_with_how_it_stands_and_several_are_counted() {
        assert_eq!(
            tasks_say(&[task("b1", "Build the app", TaskState::Stopped, 1)]).as_deref(),
            Some("Stopped \u{b7} Build the app")
        );
        let ended = [task("b1", "a", TaskState::Failed, 1), task("b2", "b", TaskState::Completed, 1)];
        assert_eq!(tasks_say(&ended).as_deref(), Some("2 ended"));
        assert_eq!(tasks_say(&[]), None);
    }

    #[test]
    fn the_chip_under_the_line_names_what_runs_and_for_how_long() {
        let one =
            [task("b1", "npm run dev", TaskState::Running, 1_000), task("b2", "Build", TaskState::Completed, 500)];
        let said = |tasks: &[Task], now_ms| (running_says(tasks), running_for(tasks, now_ms));
        let both = |what: &str, lasted: Option<&str>| (Some(what.to_owned()), lasted.map(str::to_owned));
        assert_eq!(said(&one, 1_000 + 125_000), both("npm run dev", Some("2m 5s")));
        let two = [task("b1", "a", TaskState::Running, 4_000), task("b2", "b", TaskState::Paused, 1_000)];
        assert_eq!(said(&two, 61_000), both("2 running", Some("1m 0s")));
        assert_eq!(said(&[task("b1", "", TaskState::Running, 0)], 9), both("Running", None));
        assert_eq!(said(&[task("b1", "a", TaskState::Failed, 1)], 9), (None, None));
    }

    #[test]
    fn a_sessions_changes_say_how_many_files_and_where() {
        let changes = |files, projects: &[&str]| Changes {
            turn: 1,
            files,
            projects: projects.iter().map(|name| (*name).to_owned()).collect(),
        };
        assert_eq!(files_in(&changes(1, &["storefront"])), "1 file · storefront");
        assert_eq!(files_of(&changes(1, &["storefront"]), 1), "1 file");
        assert_eq!(files_of(&changes(5, &["storefront", "storefront-web", "storefront-ios"]), 3), "5 files");
        assert_eq!(files_of(&changes(2, &["storefront-web"]), 3), "2 files in storefront-web");
        assert_eq!(files_of(&changes(4, &["storefront", "storefront-web"]), 3), "4 files in 2 projects");
        assert_eq!(files_in(&changes(5, &["storefront", "storefront-web", "storefront-ios"])), "5 files · 3 projects");
    }
}
