//! The pull requests a team's members made: beside each member in the Team panel, and under the
//! Line of the session that leads the team, whose work they are.

use crate::i18n::tr_args;
use icebow_proto::{GitHubLink, SessionId, SessionSummary, TeamMember};
use nsh_core::prelude::*;

use super::{
    Open, open_link,
    pulls::{
        chip_state_among, is_finished, pr_dedup_key, pr_matches_link, pull_requests, running_checks, waits_to_merge,
    },
};
use crate::{
    desk::{Desk, order::leads_team},
    host::Host,
    keybindings::{NavZone, current_keybindings},
    stage::SurfaceId,
    ui::{NavFocusable, PullRequestChipStatus, hint_on, pull_request_chip},
};

/// More unfinished pull requests of a team than this are one chip under the Line, which opens it.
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

/// The unfinished pull requests of the team `id` leads, without those `id` lists as its own.
fn pulls_led_by(desk: Desk, host: Host, id: &SessionId) -> Vec<TeamPull> {
    let Some(root) = host.session(id).filter(|session| session.team.as_ref().is_some_and(|team| team.is_root)) else {
        return Vec::new();
    };
    let mut listed: Vec<_> = pull_requests(&root).iter().map(pr_dedup_key).collect();
    let members = host.team_for(id).map(|team| team.members).unwrap_or_default();
    let mut pulls: Vec<TeamPull> = members.iter().flat_map(|member| pulls_of(desk, host, member)).collect();
    pulls.retain(|pull| {
        let key = pr_dedup_key(&pull.link);
        let shown = !is_finished(&pull.by, &pull.link) && !listed.contains(&key);
        if shown {
            listed.push(key);
        }
        shown
    });
    pulls
}

/// A chip for each of `pulls`, naming its repository when they are to several.
pub(in crate::screens) fn pull_chips(
    gh: Open,
    pulls: Memo<Vec<TeamPull>>,
    zone: NavZone,
    enabled: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    each(
        move || pulls.get(),
        |pull: &TeamPull| (pull.by.id.clone(), pr_dedup_key(&pull.link)),
        move |pull, at| {
            let state = computed(move || {
                let all: Vec<GitHubLink> = pulls.with(|pulls| pulls.iter().map(|pull| pull.link.clone()).collect());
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

/// The team's unfinished pull requests under the Line of the session that leads it.
pub(in crate::screens) fn under_line(
    desk: Desk,
    host: Host,
    gh: Open,
    id: impl Fn() -> SessionId + Copy + 'static,
    enabled: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let pulls = computed(move || pulls_led_by(desk, host, &id()));
    let few = computed(move || pulls.with(|pulls| pulls.len() <= MOST_UNDER_LINE) || !leads_team(host, &id()));
    dynamic(move || {
        if few.get() {
            return untracked(|| pull_chips(gh, pulls, NavZone::Session, enabled)).into_element();
        }
        let says = move || SharedString::from(format!("{} team PRs", pulls.with(Vec::len)));
        let open = move || desk.stage().open(SurfaceId::team());
        pull_request_chip(|| PullRequestChipStatus::Open, says)
            .test_id("team-pull-requests")
            .on_press(open)
            .nav_focus_scoped_when(NavZone::Session, 2, 500, false, enabled, move || {
                open();
                true
            })
            .into_element()
    })
}

#[cfg(test)]
mod tests {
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

    fn of_team(id: &str, links: Vec<GitHubLink>) -> SessionSummary {
        let team = SessionTeam {
            root: SessionId("w-root".into()),
            root_host: None,
            root_computer: None,
            is_root: id == "w-root",
            working: 0,
            waiting: 1,
            needs_you: 0,
            total_members: 2,
            has_tasks: false,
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
            let hear = move |links: Vec<GitHubLink>| {
                // The session that leads lists #1 itself, so it is not said twice.
                let root = of_team("w-root", vec![pull(1, "open")]);
                host.hear_for_test(Update::Sessions(vec![root, of_team("w-fe", links)]));
            };
            hear(vec![pull(1, "open"), pull(2, "merged"), pull(627, "open")]);
            host.hear_for_test(Update::Team(Box::new(TeamSnapshot {
                root: SessionId("w-root".into()),
                title: String::new(),
                members: vec![member("w-fe"), member("w-be")],
                posts: Vec::new(),
                tasks: Vec::new(),
                wakes_paused: false,
                updated_ms: 0,
            })));
            let more = move || hear((10..14).map(|number| pull(number, "open")).collect());
            let beside = computed(move || pulls_of(desk, host, &member("w-fe")));
            let under = |id: &'static str| under_line(desk, host, gh, move || SessionId(id.into()), || true);
            view()
                .child(nsh_base::button().test_id("more").on_press(more).child(text("More")))
                .child(view().test_id("beside").child(pull_chips(gh, beside, NavZone::Stage, || true)))
                .child(view().test_id("under-root").child(under("w-root")))
                .child(view().test_id("under-member").child(under("w-fe")))
        }

        let mut config = EngineConfig::new(Root::of::<Harness>());
        config.environment.os = Os::Ios;
        config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:PR #2 \u{b7} Merged").unwrap();
        let times = |app: &Headless, says: &str| app.screen().texts().into_iter().filter(|text| *text == says).count();
        assert_eq!(times(&app, "PR #627"), 2, "beside its member and under the leading session's Line");
        assert_eq!(times(&app, "PR #1"), 1, "the leading session lists it already");
        assert_eq!(times(&app, "PR #2 \u{b7} Merged"), 1, "a merged one leaves the Line");

        app.press("id:more").unwrap();
        app.wait_for("text:4 team PRs").unwrap();
        assert_eq!(times(&app, "PR #10"), 1);
    }
}
