//! The pull requests a team's members made: beside each member in the Team panel, and under the
//! Line of the session that leads the team, whose work they are.

use crate::i18n::tr_args;
use icebow_proto::{GitHubLink, SessionId, SessionSummary, TeamMember};
use nsh_core::prelude::*;

use super::{
    Open, open_link,
    pulls::{
        chip_state_among, is_finished, is_merged, pr_dedup_key, pr_matches_link, pull_requests, running_checks,
        waits_to_merge,
    },
};
use crate::{
    desk::{Desk, order::leads_team},
    host::Host,
    keybindings::{NavZone, current_keybindings},
    stage::SurfaceId,
    ui::{NavFocusable, PullRequestChipStatus, hint_on, pull_request_chip},
};

/// More pull requests of a team than this do not each have a chip under the Line: see [`split_under_line`].
const MOST_UNDER_LINE: usize = 3;

/// A pull request and the member's session that made it, on the computer it runs on.
#[derive(Clone, PartialEq)]
pub(in crate::screens) struct TeamPull {
    host: Host,
    by: SessionSummary,
    link: GitHubLink,
}

impl TeamPull {
    fn state_among(&self, all: &[GitHubLink]) -> (PullRequestChipStatus, SharedString) {
        let checked = running_checks(&self.by).and_then(|ci| ci.pr);
        let (status, says) = chip_state_among(&self.by, &self.link, all);
        let running = checked.is_some_and(|pr| pr_matches_link(&self.link, pr.number, &pr.url));
        if running && !waits_to_merge(&self.by, &self.link) {
            return (status, format!("{says} \u{b7} Running").into());
        }
        (status, says.into())
    }
}

/// What `member` made. Its own session knows, so a member on a computer this device is not paired
/// with has none here.
pub(in crate::screens) fn pulls_of(desk: Desk, root_host: Host, member: &TeamMember) -> Vec<TeamPull> {
    let host = match member.host.as_ref() {
        Some(id) => desk.host_by_id(id),
        None => Some(root_host),
    };
    let Some((host, by)) =
        host.filter(Host::github_enabled).and_then(|host| Some((host, host.session(&member.session)?)))
    else {
        return Vec::new();
    };
    pull_requests(&by).into_iter().map(|link| TeamPull { host, by: by.clone(), link }).collect()
}

/// The pull requests of the team `id` leads, merged and closed ones too, without those `id` lists
/// as its own.
pub(in crate::screens) fn pulls_led_by(desk: Desk, host: Host, id: &SessionId) -> Vec<TeamPull> {
    let Some(root) = host.session(id).filter(|session| session.team.as_ref().is_some_and(|team| team.is_root)) else {
        return Vec::new();
    };
    let mut listed: Vec<_> = pull_requests(&root).iter().map(pr_dedup_key).collect();
    let members = host.team_for(id).map(|team| team.members).unwrap_or_default();
    let mut pulls: Vec<TeamPull> = members.iter().flat_map(|member| pulls_of(desk, host, member)).collect();
    pulls.retain(|pull| {
        let key = pr_dedup_key(&pull.link);
        let shown = !listed.contains(&key);
        if shown {
            listed.push(key);
        }
        shown
    });
    pulls
}

/// A team's `pulls` under the Line: those with a chip each, and those one chip counts. Past a few,
/// what the team finished over time is counted, so that it never hides what is still open.
fn split_under_line(pulls: Vec<TeamPull>) -> (Vec<TeamPull>, Vec<TeamPull>) {
    let finished = pulls.iter().filter(|pull| is_finished(&pull.by, &pull.link)).count();
    if pulls.len() - finished > MOST_UNDER_LINE {
        return (Vec::new(), pulls);
    }
    // One alone says more on a chip of its own than counted on one.
    if pulls.len() <= MOST_UNDER_LINE || finished == 1 {
        return (pulls, Vec::new());
    }
    pulls.into_iter().partition(|pull| !is_finished(&pull.by, &pull.link))
}

/// How many `pulls` are and how they stand together, for the chip that counts them.
fn counted_state(pulls: &[TeamPull]) -> (PullRequestChipStatus, SharedString) {
    let count = pulls.len();
    let merged = pulls.iter().filter(|pull| is_merged(&pull.by, &pull.link)).count();
    if pulls.iter().any(|pull| !is_finished(&pull.by, &pull.link)) {
        (PullRequestChipStatus::Open, tr_args("app.github_team.count_prs", &[("count", &count)]))
    } else if merged == count {
        (PullRequestChipStatus::Merged, tr_args("app.github_team.count_prs_merged", &[("count", &count)]))
    } else {
        let status = if merged > 0 { PullRequestChipStatus::Merged } else { PullRequestChipStatus::Closed };
        (status, tr_args("app.github_team.count_prs_finished", &[("count", &count)]))
    }
}

/// A chip for each of `pulls`, naming its repository when they are to several.
pub(in crate::screens) fn pull_chips(
    gh: Open,
    pulls: Memo<Vec<TeamPull>>,
    zone: NavZone,
    enabled: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    chips_among(gh, pulls, pulls, zone, enabled)
}

/// A chip for each of `shown`, naming its repository when `all` are to several.
fn chips_among(
    gh: Open,
    shown: Memo<Vec<TeamPull>>,
    all: Memo<Vec<TeamPull>>,
    zone: NavZone,
    enabled: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    each(
        move || shown.get(),
        |pull: &TeamPull| (pull.by.id.clone(), pr_dedup_key(&pull.link)),
        move |pull, at| {
            let state = computed(move || {
                let all: Vec<GitHubLink> = all.with(|pulls| pulls.iter().map(|pull| pull.link.clone()).collect());
                pull.with(|pull| pull.state_among(&all))
            });
            let by = move || pull.with(|pull| tr_args("app.github_team.by_who", &[("who", &pull.by.title)]));
            let open = move || {
                let pull = pull.get_untracked();
                open_link(pull.host, gh, &pull.link, &pull.by);
            };
            let order = 500_u16.saturating_add(at.get_untracked().min(99) as u16);
            pull_request_chip(move || state.with(|(status, _)| *status), move || state.with(|(_, says)| says.clone()))
                .test_id("team-pull-request")
                .on_press(open)
                .child(hint_on(by, Placement::Top))
                .nav_focus_scoped_when(zone, 2, order, false, enabled, move || {
                    open();
                    if let Some(kb) = current_keybindings() {
                        kb.nav().focus_zone(NavZone::Stage);
                    }
                    true
                })
        },
    )
}

/// The team's pull requests under the Line of the session that leads it: a chip each, and once there
/// are too many for that, one that counts the rest and opens the team.
pub(in crate::screens) fn under_line_chips(
    desk: Desk,
    host: Host,
    gh: Open,
    id: impl Fn() -> SessionId + Copy + 'static,
    pulls: Memo<Vec<TeamPull>>,
    enabled: impl Fn() -> bool + Copy + 'static,
) -> [AnyElement; 2] {
    // Without a team there is no panel for a chip that counts them to open.
    let split = move || {
        if leads_team(host, &id()) { split_under_line(pulls.get()) } else { (pulls.get(), Vec::new()) }
    };
    let own = computed(move || split().0);
    let counted = computed(move || split().1);
    let count_chip = when(
        move || counted.with(|counted| !counted.is_empty()),
        move || {
            let state = computed(move || counted.with(|counted| counted_state(counted)));
            let status = move || state.with(|(status, _)| *status);
            let says = move || state.with(|(_, says)| says.clone());
            let open = move || desk.stage().open(SurfaceId::team());
            let on_activate = move || {
                open();
                if let Some(kb) = current_keybindings() {
                    kb.nav().focus_zone(NavZone::Stage);
                }
                true
            };
            pull_request_chip(status, says).test_id("team-pull-requests").on_press(open).nav_focus_scoped_when(
                NavZone::Session,
                2,
                600,
                false,
                enabled,
                on_activate,
            )
        },
    );
    [chips_among(gh, own, pulls, NavZone::Session, enabled).into_element(), count_chip.into_element()]
}

#[cfg(test)]
fn under_line(
    desk: Desk,
    host: Host,
    gh: Open,
    id: impl Fn() -> SessionId + Copy + 'static,
    enabled: impl Fn() -> bool + Copy + 'static,
) -> [AnyElement; 2] {
    let pulls = computed(move || pulls_led_by(desk, host, &id()));
    under_line_chips(desk, host, gh, id, pulls, enabled)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use icebow_client::Update;
    use icebow_proto::{GitHubKind, SessionTeam, TeamMemberState, TeamSnapshot};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::{super::pulls::tests::session, *};
    use crate::screens::settings::Opener;

    fn pull(number: u64, state: &str) -> GitHubLink {
        GitHubLink {
            kind: GitHubKind::PullRequest,
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            state: state.into(),
            repo: "o/r".into(),
            ..GitHubLink::default()
        }
    }

    fn of_team(id: &str, total_members: u16, links: Vec<GitHubLink>) -> SessionSummary {
        let team = SessionTeam {
            root: SessionId("w-root".into()),
            root_host: None,
            root_computer: None,
            is_root: id == "w-root",
            working: 0,
            waiting: 1,
            needs_you: 0,
            total_members,
            has_tasks: false,
            planned: false,
        };
        SessionSummary { id: SessionId(id.into()), links, team: Some(team), ..session() }
    }

    fn member(id: &str) -> TeamMember {
        TeamMember {
            session: SessionId(id.into()),
            parent: None,
            title: String::new(),
            host: None,
            computer: String::new(),
            agent_id: String::new(),
            agent_name: String::new(),
            model: None,
            effort: None,
            branch: None,
            state: TeamMemberState::Waiting,
            activity: String::new(),
            request_title: None,
            tasks: Vec::new(),
            created_ms: 0,
            updated_ms: 0,
        }
    }

    #[test]
    fn a_member_pull_request_shows_beside_it_and_under_the_line_of_the_session_that_leads() {
        #[component]
        fn Harness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-pulls-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let gh = Open::new(desk, Opener::new(signal(None)));
            let hear_of = move |members: u16, links: Vec<GitHubLink>| {
                // The session that leads lists #1 itself, so it is not said twice.
                let root = of_team("w-root", members, vec![pull(1, "open")]);
                host.hear_for_test(Update::Sessions(vec![root, of_team("w-fe", members, links)]));
            };
            let hear = move |links| hear_of(2, links);
            hear(vec![pull(1, "open"), pull(2, "merged"), pull(627, "open")]);
            host.hear_for_test(Update::Team(Box::new(TeamSnapshot {
                root: SessionId("w-root".into()),
                title: String::new(),
                members: vec![member("w-fe"), member("w-be")],
                posts: Vec::new(),
                newest_post: 0,
                tasks: Vec::new(),
                wakes_paused: false,
                updated_ms: 0,
            })));
            let of = |numbers: std::ops::Range<u64>, state: &'static str| numbers.map(move |n| pull(n, state));
            let elsewhere = || GitHubLink { repo: "o/site".into(), url: String::new(), ..pull(14, "open") };
            let steps = move |step: &str| match step {
                "open" => hear(of(10..14, "open").collect()),
                "landed" => hear(of(10..14, "merged").chain([elsewhere()]).collect()),
                "one" => hear(of(10..13, "open").chain(of(13..14, "merged")).collect()),
                "merged" => hear(of(10..14, "merged").collect()),
                "no-team" => hear_of(1, of(10..14, "merged").collect()),
                _ => hear(of(10..13, "merged").chain(of(13..14, "closed")).collect()),
            };
            let step =
                move |id: &'static str| nsh_base::button().test_id(id).on_press(move || steps(id)).child(text("Step"));
            let beside = computed(move || pulls_of(desk, host, &member("w-fe")));
            let under = |id: &'static str| under_line(desk, host, gh, move || SessionId(id.into()), || true);
            view()
                .children(["open", "landed", "one", "merged", "closed", "no-team"].map(step))
                .child(view().test_id("beside").child(pull_chips(gh, beside, NavZone::Stage, || true)))
                .child(view().test_id("under-root").children(under("w-root")))
                .child(view().test_id("under-member").children(under("w-fe")))
        }

        let mut config = EngineConfig::new(Root::of::<Harness>());
        config.environment.os = Os::Ios;
        config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:PR #2 \u{b7} Merged").unwrap();
        let times = |app: &Headless, says: &str| app.screen().texts().into_iter().filter(|text| *text == says).count();
        assert_eq!(times(&app, "PR #627"), 2, "beside its member and under the leading session's Line");
        assert_eq!(times(&app, "PR #1"), 1, "the leading session lists it already");
        assert_eq!(times(&app, "PR #2 \u{b7} Merged"), 2, "a merged one stays under the Line");

        app.press("id:open").unwrap();
        app.wait_for("text:4 team PRs").unwrap();
        assert_eq!(times(&app, "PR #10"), 1, "too many for a chip each under the Line");

        app.press("id:landed").unwrap();
        app.wait_for("text:4 team PRs \u{b7} Merged").unwrap();
        assert_eq!(times(&app, "site #14"), 2, "the open one keeps its chip, named among all of the team's");
        assert_eq!(times(&app, "r #10 \u{b7} Merged"), 1);

        app.press("id:one").unwrap();
        app.wait_for_gone("id:team-pull-requests", Duration::from_secs(5)).unwrap();
        assert_eq!(times(&app, "PR #13 \u{b7} Merged"), 2, "one alone is not counted");

        app.press("id:merged").unwrap();
        app.wait_for("text:4 team PRs \u{b7} Merged").unwrap();
        assert_eq!(times(&app, "PR #10 \u{b7} Merged"), 1);

        app.press("id:closed").unwrap();
        app.wait_for("text:4 team PRs \u{b7} Finished").unwrap();

        app.press("id:no-team").unwrap();
        app.wait_for_gone("id:team-pull-requests", Duration::from_secs(5)).unwrap();
        assert_eq!(times(&app, "PR #10 \u{b7} Merged"), 2, "one started session is no team to open");
    }
}
