//! Docked/split sizing clamps and session/GitHub auto-close rules for the Stage screen.

use icebow_proto::{GitHubKind, GitHubLink, SessionId, SessionSummary};

use crate::stage::{INBOX_WIDTH, MIN_CHAT_WIDTH, MIN_SPLIT_PANE_HEIGHT, MIN_STAGE_WIDTH};

/// Clamps the docked Right Stage width so neither the Stage nor the conversation column gets
/// squished below readable bounds.
pub(super) fn clamp_stage_width(desired: f32, window_width: f32, side_visible: bool, min_surface: f32) -> f32 {
    let min_surface = if min_surface.is_finite() { min_surface } else { MIN_STAGE_WIDTH };
    let min_w = min_surface.max(MIN_STAGE_WIDTH);
    if !window_width.is_finite() {
        return min_w;
    }
    let side_w = if side_visible { INBOX_WIDTH } else { 0.0 };
    let remaining = (window_width - side_w).max(min_w);
    let max_by_chat = (remaining - MIN_CHAT_WIDTH).max(min_w);
    let max_share = if side_visible { remaining * 0.60 } else { remaining * 0.65 };
    let max_w = max_by_chat.min(max_share.max(min_w));
    if !desired.is_finite() {
        return min_w;
    }
    desired.clamp(min_w, max_w)
}

/// Clamps the top pane fraction inside a vertically split Stage so both panes stay at least
/// [`MIN_SPLIT_PANE_HEIGHT`] tall.
pub(super) fn clamp_split_ratio(desired: f32, total_height: f32) -> f32 {
    if !total_height.is_finite() || total_height <= 2.0 * MIN_SPLIT_PANE_HEIGHT {
        return 0.5;
    }
    let min_ratio = (MIN_SPLIT_PANE_HEIGHT / total_height).clamp(0.2, 0.45);
    let max_ratio = (1.0 - min_ratio).clamp(0.55, 0.8);
    if !desired.is_finite() {
        return 0.5;
    }
    desired.clamp(min_ratio, max_ratio)
}

/// Whether a Stage surface owned by `(surface_host, owner_session)` should auto-close after the
/// active main conversation changes to `active` (or `None` when leaving to Home / a new session).
pub(super) fn should_close_session_surface<H: PartialEq>(
    surface_host: &H,
    owner_session: &SessionId,
    owner_settled: bool,
    active: Option<(&H, &SessionId)>,
) -> bool {
    owner_settled && active != Some((surface_host, owner_session))
}

/// Snapshot of an opened GitHub Stage item used to decide whether it should auto-close on a
/// session switch.
#[derive(Debug, Clone)]
pub(super) struct GitHubSurfaceProbe<'a, H> {
    pub host: &'a H,
    pub kind: GitHubKind,
    pub number: u64,
    pub repo: &'a str,
    pub origin_session: Option<(&'a H, &'a SessionId)>,
    pub detail_linked_sessions: &'a [SessionId],
    pub detail_merged: bool,
}

fn github_link_matches(link: &GitHubLink, repo: &str, kind: GitHubKind, number: u64) -> bool {
    link.kind == kind
        && link.number == number
        && (repo.is_empty() || link.repo.is_empty() || link.repo.eq_ignore_ascii_case(repo))
}

/// Whether the opened GitHub Stage surface should auto-close after switching from `prev` to
/// `active`.
pub(super) fn should_close_github_surface<'a, H: PartialEq>(
    item: &GitHubSurfaceProbe<'a, H>,
    prev: Option<(&'a H, &'a SessionSummary)>,
    active: Option<(&'a H, &'a SessionId, Option<&'a SessionSummary>)>,
    mut lookup_session: impl FnMut(&H, &SessionId) -> Option<SessionSummary>,
) -> bool {
    let mut owners: Vec<(&H, &SessionId)> = item.origin_session.into_iter().collect();
    let mut push_owner = |host: &'a H, id: &'a SessionId| {
        if !owners.contains(&(host, id)) {
            owners.push((host, id));
        }
    };
    for linked in item.detail_linked_sessions {
        push_owner(item.host, linked);
    }
    if let Some((prev_host, prev_summary)) = prev
        && prev_summary.links.iter().any(|l| github_link_matches(l, item.repo, item.kind, item.number))
    {
        push_owner(prev_host, &prev_summary.id);
    }

    if owners.is_empty() {
        return false;
    }

    if let Some((active_host, active_id, active_summary)) = active {
        if owners.contains(&(active_host, active_id)) {
            return false;
        }
        if active_summary
            .is_some_and(|s| s.links.iter().any(|l| github_link_matches(l, item.repo, item.kind, item.number)))
        {
            return false;
        }
    }

    if item.kind == GitHubKind::PullRequest && item.detail_merged {
        return true;
    }

    let mut all_settled = true;
    for (host, id) in owners {
        let Some(summary) = lookup_session(host, id) else {
            all_settled = false;
            continue;
        };
        if item.kind == GitHubKind::PullRequest
            && summary.links.iter().any(|l| {
                github_link_matches(l, item.repo, item.kind, item.number) && l.state.eq_ignore_ascii_case("merged")
            })
        {
            return true;
        }
        if !summary.settled && !summary.archived {
            all_settled = false;
        }
    }
    all_settled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::session_summary;

    fn make_session(id: &str, settled: bool, archived: bool, links: Vec<GitHubLink>) -> SessionSummary {
        SessionSummary { settled, archived, links, ..session_summary(id) }
    }

    fn pr_link(number: u64, repo: &str, state: &str) -> GitHubLink {
        GitHubLink {
            kind: GitHubKind::PullRequest,
            number,
            url: format!("https://github.com/{repo}/pull/{number}"),
            title: format!("PR #{number}"),
            state: state.into(),
            repo: repo.into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        }
    }

    #[test]
    fn width_clamping_protects_chat_and_stage_minimums() {
        assert_eq!(clamp_stage_width(460.0, 1440.0, true, 320.0), 460.0);
        assert_eq!(clamp_stage_width(200.0, 1440.0, true, 320.0), 320.0);
        assert_eq!(clamp_stage_width(900.0, 1440.0, true, 320.0), 684.0);
        assert_eq!(clamp_stage_width(800.0, 1100.0, false, 320.0), 680.0);
        assert_eq!(clamp_stage_width(460.0, 1100.0, false, 320.0), 460.0);
        assert_eq!(clamp_stage_width(460.0, 820.0, false, 320.0), 400.0);
    }

    #[test]
    fn split_ratio_clamping_protects_pane_minimum_heights() {
        assert_eq!(clamp_split_ratio(0.60, 600.0), 0.60);
        assert!((clamp_split_ratio(0.05, 600.0) - 0.30).abs() < 0.001);
        assert!((clamp_split_ratio(0.95, 600.0) - 0.70).abs() < 0.001);
        assert_eq!(clamp_split_ratio(0.80, 300.0), 0.5);
    }

    #[test]
    fn clamp_stage_width_and_split_ratio_guard_against_non_finite() {
        let w = clamp_stage_width(f32::NAN, 1200.0, true, 320.0);
        assert!(w.is_finite() && w >= 320.0);
        let r = clamp_split_ratio(f32::NAN, 800.0);
        assert!(r.is_finite() && (0.2..=0.8).contains(&r));
        let r_inf = clamp_split_ratio(f32::INFINITY, 800.0);
        assert!(r_inf.is_finite() && (0.2..=0.8).contains(&r_inf));
    }

    #[test]
    fn session_surface_closes_only_when_owner_settled_and_not_active() {
        let h1 = "host-a";
        let h2 = "host-b";
        let w1 = SessionId("w1324".into());
        let w2 = SessionId("w1326".into());

        assert!(should_close_session_surface(&h1, &w1, true, Some((&h1, &w2))));
        assert!(should_close_session_surface(&h1, &w1, true, Some((&h2, &w1))));
        assert!(should_close_session_surface(&h1, &w1, true, None));
        assert!(!should_close_session_surface(&h1, &w1, true, Some((&h1, &w1))));
        assert!(!should_close_session_surface(&h1, &w1, false, Some((&h1, &w2))));
        assert!(!should_close_session_surface(&h1, &w1, false, None));
    }

    #[test]
    fn github_surface_closes_for_merged_pr_and_settled_owner_but_protects_active_and_standalone() {
        let h1 = "host-a";
        let h2 = "host-b";
        let w1 = SessionId("w1324".into());
        let w2 = SessionId("w1326".into());
        let w3 = SessionId("w1327".into());

        let settled_w1 = make_session("w1324", true, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
        let unsettled_w1_merged_link =
            make_session("w1324", false, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
        let active_w1 = make_session("w1324", false, false, vec![pr_link(385, "tacshi/Icebow", "OPEN")]);
        let active_w2 = make_session("w1326", false, false, Vec::new());
        let active_w2_same_pr = make_session("w1326", false, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
        let archived_w1 = make_session("w1324", false, true, Vec::new());

        let merged_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 385,
            repo: "tacshi/icebow",
            origin_session: Some((&h1, &w1)),
            detail_linked_sessions: std::slice::from_ref(&w1),
            detail_merged: true,
        };
        assert!(should_close_github_surface(
            &merged_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| (*id == w1).then(|| settled_w1.clone()),
        ));
        assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), None, |_, id| {
            (*id == w1).then(|| settled_w1.clone())
        }));
        assert!(should_close_github_surface(
            &merged_probe,
            Some((&h1, &active_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| (*id == w1).then(|| active_w1.clone()),
        ));

        let uncached_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 385,
            repo: "tacshi/icebow",
            origin_session: Some((&h1, &w1)),
            detail_linked_sessions: &[],
            detail_merged: false,
        };
        assert!(should_close_github_surface(
            &uncached_probe,
            Some((&h1, &unsettled_w1_merged_link)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| (*id == w1).then(|| unsettled_w1_merged_link.clone()),
        ));
        assert!(should_close_github_surface(
            &uncached_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| (*id == w1).then(|| make_session(
                "w1324",
                true,
                false,
                vec![pr_link(385, "tacshi/Icebow", "OPEN")]
            )),
        ));
        assert!(!should_close_github_surface(
            &uncached_probe,
            Some((&h1, &active_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| (*id == w1).then(|| active_w1.clone()),
        ));
        assert!(!should_close_github_surface(
            &merged_probe,
            Some((&h1, &active_w2)),
            Some((&h1, &w1, Some(&settled_w1))),
            |_, id| (*id == w1).then(|| settled_w1.clone()),
        ));
        assert!(!should_close_github_surface(
            &merged_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2_same_pr))),
            |_, id| (*id == w1).then(|| settled_w1.clone()),
        ));
        assert!(should_close_github_surface(
            &merged_probe,
            Some((&h1, &settled_w1)),
            Some((&h2, &w1, None)),
            |_, id| { (*id == w1).then(|| settled_w1.clone()) }
        ));
        assert!(should_close_github_surface(
            &merged_probe,
            Some((&h1, &active_w2)),
            Some((&h1, &w3, None)),
            |_, id| { (*id == w1).then(|| settled_w1.clone()) }
        ));

        let shared_owners = [w1.clone(), w3.clone()];
        let shared_open_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 385,
            repo: "tacshi/icebow",
            origin_session: Some((&h1, &w1)),
            detail_linked_sessions: &shared_owners,
            detail_merged: false,
        };
        let active_w3 = make_session("w1327", false, false, Vec::new());
        assert!(!should_close_github_surface(
            &shared_open_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| if *id == w1 {
                Some(make_session("w1324", true, false, Vec::new()))
            } else {
                Some(active_w3.clone())
            },
        ));

        let standalone_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 999,
            repo: "tacshi/icebow",
            origin_session: None,
            detail_linked_sessions: &[],
            detail_merged: true,
        };
        assert!(!should_close_github_surface(
            &standalone_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, _| None,
        ));

        let issue_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::Issue,
            number: 42,
            repo: "tacshi/icebow",
            origin_session: Some((&h1, &w1)),
            detail_linked_sessions: &[],
            detail_merged: false,
        };
        assert!(should_close_github_surface(
            &issue_probe,
            Some((&h1, &archived_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, id| (*id == w1).then(|| archived_w1.clone()),
        ));

        assert!(!should_close_github_surface(
            &uncached_probe,
            Some((&h1, &active_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_, _| None,
        ));

        let lent_probe = GitHubSurfaceProbe { host: &h2, detail_linked_sessions: &[], ..merged_probe.clone() };
        assert!(!should_close_github_surface(&lent_probe, None, Some((&h1, &w1, None)), |_, _| None));
        assert!(should_close_github_surface(&lent_probe, None, Some((&h2, &w1, None)), |_, _| None));
        assert!(should_close_github_surface(
            &GitHubSurfaceProbe { host: &h2, ..uncached_probe.clone() },
            None,
            None,
            |host, id| (*host == h1 && *id == w1).then(|| settled_w1.clone()),
        ));
    }
}
