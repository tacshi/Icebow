//! The GitHub view: the pull requests and issues of the host's projects on GitHub, and one of them
//! opened.

use std::sync::{Arc, Mutex};

use nsh_core::{MountItem, animation::AnimationProp};

use crate::*;

/// The GitHub view, over the sessions.
const VIEW: &str = "id:result";

/// Adds `code/<name>`, a repository whose `origin` is on GitHub, as a project; `fake_gh` lists an
/// open pull request for it when `pulls`.
pub(crate) fn on_github(bench: &Bench, name: &str, pulls: bool) {
    let folder = bench.home.join("code").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    git(&folder, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&folder, &["remote", "add", "origin", &format!("https://github.com/ada/{name}.git")]);
    if pulls {
        std::fs::write(folder.join(".git/fake-open-pr"), "main").unwrap();
    }
    bench.project(name);
}

/// The views whose opacity is bound to new animated values from now on, as a view's opening
/// motion binds it when it starts.
fn fades(app: &mut Headless) -> Arc<Mutex<Vec<u32>>> {
    let faded = Arc::new(Mutex::new(Vec::new()));
    let kept = faded.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::AnimationBindings { id, bindings } = item
                && bindings.iter().any(|(prop, _)| *prop == AnimationProp::Opacity)
            {
                kept.lock().unwrap().push(*id);
            }
        }
    });
    faded
}

/// The GitHub view as it opened, and the views that faded in since.
struct Opened {
    view: u32,
    faded: Arc<Mutex<Vec<u32>>>,
}

impl Opened {
    /// Waits for `what` in the GitHub view, which must still be the view that opened, not faded in
    /// again: one that opens again shows the sessions under it as it fades in.
    fn shows(&self, app: &mut Headless, what: &str) -> Result<(), String> {
        app.wait_for(&format!("{VIEW} >> {what}"))?;
        assert_eq!(app.screen().id(VIEW)?, self.view, "the GitHub view was made again to show {what}");
        let again = self.faded.lock().unwrap().contains(&self.view);
        assert!(!again, "the GitHub view faded in again to show {what}");
        Ok(())
    }
}

#[test]
fn the_github_view_stays_in_place_as_it_turns_to_another_repository_list_or_item() -> Result<(), String> {
    let mut bench = Bench::new("github-stays");
    bench.use_fake_gh();
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    on_github(&bench, "harbour-lights", false);
    app.wait_for("label:Work in harbour-lights")?;
    app.wait_for("id:open-github")?;
    let faded = fades(&mut app);
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Project: All projects"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:No pull request selected"))?;
    let view = app.screen().id(VIEW)?;
    assert!(faded.lock().unwrap().contains(&view), "the GitHub view fades in as it opens");
    faded.lock().unwrap().clear();
    let opened = Opened { view, faded };
    app.press(&format!("{VIEW} >> label:Project: All projects"))?;
    app.press("label:Project: harbour-lights")?;
    opened.shows(&mut app, "text:No matching pull requests.")?;
    app.press(&format!("{VIEW} >> label:Project: harbour-lights"))?;
    app.press("label:Project: tide-tables")?;
    opened.shows(&mut app, "label:Pull request #12: Fix the Tuesday times")?;
    app.press(&format!("{VIEW} >> text:Issues"))?;
    opened.shows(&mut app, "label:/^Issue #18: Support dark theme/")?;
    app.press(&format!("{VIEW} >> label:/^Issue #18: Support dark theme/"))?;
    opened.shows(&mut app, "text:Work on issue")?;
    opened.shows(&mut app, "label:/^Issue #18: Support dark theme/")?;
    app.press(&format!("{VIEW} >> label:Project: tide-tables"))?;
    app.press("label:Project: All projects")?;
    opened.shows(&mut app, "text:Work on issue")?;
    app.press("label:Back to sessions")?;
    app.wait_for_gone(VIEW, GONE)
}

#[test]
fn without_room_beside_the_list_an_item_opens_instead_of_it_and_back_returns_to_it() -> Result<(), String> {
    let mut bench = Bench::new("github-narrow");
    bench.use_fake_gh();
    let _host = bench.host(5);
    on_github(&bench, "tide-tables", true);
    let mut app = bench.mac(COLUMN);
    app.wait_for("id:open-github")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:Agent review"))?;
    app.wait_for_gone(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"), GONE)?;
    app.press("label:Back to sessions")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press("label:Back to sessions")?;
    app.wait_for_gone(VIEW, GONE)
}

#[test]
fn a_pull_request_merged_in_the_github_view_stays_there_to_delete_its_branch_or_revert_it() -> Result<(), String> {
    for (name, size, check_revert) in [("wide", PANES, true), ("narrow", COLUMN, false)] {
        let mut bench = Bench::new(&format!("github-merged-{name}"));
        bench.use_fake_gh();
        let _host = bench.host(5);
        let mut app = bench.mac(size);
        app.wait_for("Nothing here yet")?;
        on_github(&bench, "tide-tables", true);
        on_github(&bench, "harbour-lights", true);
        let folder = bench.home.join("code").join("tide-tables");
        git(&folder, &["branch", "tide-fix"]);
        app.wait_for("id:open-github")?;
        let faded = fades(&mut app);
        app.press("id:open-github")?;
        app.wait_for(&format!("{VIEW} >> text:/^tide-tables #12 /"))?;
        app.press(&format!("{VIEW} >> text:/^tide-tables #12 /"))?;
        app.wait_for(&format!("{VIEW} >> text:No conflicts with main"))?;
        faded.lock().unwrap().clear();
        let opened = Opened { view: app.screen().id(VIEW)?, faded };
        app.wait_for(&format!("{VIEW} >> text:Merge PR"))?;
        app.press(&format!("{VIEW} >> text:Merge PR"))?;
        app.press(&format!("{VIEW} >> text:Confirm merge"))?;

        // Even with harbour-lights #12 still open (and on narrow windows), merging stays on
        // tide-tables #12 so the user can delete its branch or revert it right away.
        opened.shows(&mut app, "text:Merged into main")?;
        opened.shows(&mut app, "text:Delete branch")?;
        opened.shows(&mut app, "text:/^tide-tables #12 /")?;
        assert!(folder.join(".git/fake-merged").exists(), "{name}: it merged on GitHub");

        app.press(&format!("{VIEW} >> text:Delete branch"))?;
        opened.shows(&mut app, "text:Its branch, tide-fix, is deleted.")?;
        assert!(folder.join(".git/fake-branch-deleted").exists(), "{name}: the branch is deleted on GitHub");
        assert_eq!(git(&folder, &["branch", "--list", "tide-fix"]), "", "{name}: and here, holding nothing more");
        app.wait_for_gone(&format!("{VIEW} >> text:Delete branch"), GONE)?;

        if check_revert {
            app.press(&format!("{VIEW} >> text:Revert"))?;
            opened.shows(&mut app, "text:/^tide-tables #13 /")?;
            opened.shows(&mut app, "text:Merge PR")?;
            assert!(folder.join(".git/fake-reverted").exists(), "a pull request reverting it is opened on GitHub");
        } else {
            // Returning to the list on a narrow window finds "Merged and closed" already unfolded
            // with the merged PR visible.
            app.press(&format!("{VIEW} >> id:github-detail-back"))?;
            opened.shows(&mut app, "label:Pull request #12: Fix the Tuesday times, Merged")?;
        }
    }
    Ok(())
}

#[test]
fn merge_conflicts_wake_the_agent_automatically_without_an_offer_card() -> Result<(), String> {
    let mut bench = Bench::new("github-conflict-auto-wake");
    bench.use_fake_gh();
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    let folder = bench.home.join("code").join("tide-tables");
    // The agent's pushes go to a folder here, not to GitHub.
    let remote = bench.home.join("tide-tables.git");
    git(&bench.home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&folder, &["config", "remote.origin.pushurl", remote.to_str().unwrap()]);
    let conflicting = folder.join(".git/fake-conflicting");
    std::fs::write(&conflicting, "").unwrap();
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;
    let s1 = bench.session_id(1);
    let watch =
        icebow_proto::Call::GitHubWatchPr { session: s1, number: Some(12), auto_wake: Some(false), watch: true };
    // Asked as the agent would, once the session is there with its folder.
    let watched = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        icebow_client::ask_once(&bench.home, watch.clone()).is_ok()
    });
    assert!(watched, "the host never watched #12");

    // Even with auto_wake disabled, conflicts wake the agent directly without showing an offer card.
    app.wait_for_within("text:/PR #12 has merge conflicts with main/", Duration::from_secs(20))?;
    assert_eq!(app.screen().count("text:/^Resolve conflicts$/")?, 0, "no conflict question card should appear");
    let _ = std::fs::remove_file(&conflicting);
    Ok(())
}

#[test]
fn on_a_wide_tablet_sheet_the_github_controls_align_inside_the_list_header_and_truncate_long_names()
-> Result<(), String> {
    let mut bench = Bench::new("github-tablet-bounds");
    bench.use_fake_gh();
    let _host = bench.host(5);
    let mut app = bench.touch(PANES);
    app.wait_for("Nothing here yet")?;
    let long_repo = "very-long-repository-name-that-truncates";
    on_github(&bench, long_repo, true);
    on_github(&bench, "harbour-lights", false);
    app.wait_for("label:Work in harbour-lights")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Project: All projects"))?;
    app.press(&format!("{VIEW} >> label:Project: All projects"))?;
    app.press(&format!("label:Project: {long_repo}"))?;
    app.wait_for(&format!("{VIEW} >> label:Project: {long_repo}"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    let bounds = |app: &Headless, sel: &str| -> Result<Bounds<Points>, String> {
        Ok(app.screen().layout(sel)?.ok_or_else(|| format!("{sel} is laid out nowhere"))?.bounds)
    };
    let sheet = bounds(&app, VIEW)?;
    let list_right = sheet.origin.x.0 + 340.0;

    let project = bounds(&app, &format!("{VIEW} >> label:Project: {long_repo}"))?;
    let kind = bounds(&app, &format!("{VIEW} >> label:Item type"))?;
    let issues_tab = bounds(&app, &format!("{VIEW} >> label:Item type >> role:tab >> nth=1"))?;
    let filter = bounds(&app, &format!("{VIEW} >> label:Filter\u{2026}"))?;
    let row = bounds(&app, &format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    let project_right = project.origin.x.0 + project.size.width.0;
    let kind_right = kind.origin.x.0 + kind.size.width.0;
    let issues_tab_right = issues_tab.origin.x.0 + issues_tab.size.width.0;
    let filter_right = filter.origin.x.0 + filter.size.width.0;

    assert!(
        (project.origin.y.0 - kind.origin.y.0).abs() < 2.0,
        "project picker ({project:?}) and GitHub kind ({kind:?}) should stay on one row without wrapping"
    );
    assert!(
        project_right <= kind.origin.x.0,
        "truncated project picker ({project:?}) must not overlap GitHub kind ({kind:?})"
    );
    assert!(
        project.origin.y.0 + project.size.height.0 <= filter.origin.y.0,
        "project picker ({project:?}) should sit in the list header above the filter ({filter:?})"
    );
    assert!(
        kind.origin.y.0 + kind.size.height.0 <= filter.origin.y.0,
        "GitHub kind ({kind:?}) should sit in the list header above the filter ({filter:?})"
    );
    assert!(
        filter_right <= kind_right,
        "the filter's words ({filter:?}) should end inside the right edge of GitHub kind ({kind_right})"
    );
    assert!(
        (kind_right - issues_tab_right - 3.0).abs() < 1.0,
        "Issues tab right edge ({issues_tab_right}) should fill to the 3px inner padding of GitHub kind ({kind_right})"
    );
    assert!(
        kind_right <= list_right,
        "GitHub kind ({kind:?}) must stay inside the 340px list pane (right edge {list_right})"
    );
    assert!(
        row.origin.x.0 + row.size.width.0 <= list_right,
        "list row ({row:?}) must stay inside the 340px list pane (right edge {list_right})"
    );
    Ok(())
}

#[test]
fn the_pull_request_chip_under_the_line_opens_the_built_in_github_view() -> Result<(), String> {
    let mut bench = Bench::new("github-pr-chip");
    bench.use_fake_gh();
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    app.wait_for("label:Work in tide-tables")?;
    app.press("label:Work in tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;
    let s1 = bench.session_id(1);
    let link = icebow_proto::Call::GitHubLink {
        session: s1,
        link: icebow_proto::GitHubLink {
            kind: icebow_proto::GitHubKind::PullRequest,
            number: 12,
            title: "Fix the Tuesday times".into(),
            url: "https://github.com/ada/tide-tables/pull/12".into(),
            state: "open".into(),
            repo: "ada/tide-tables".into(),
            head_sha: None,
            draft: false,
            ..icebow_proto::GitHubLink::default()
        },
    };
    let linked = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        icebow_client::ask_once(&bench.home, link.clone()).is_ok()
    });
    assert!(linked, "the host never linked #12");

    // What GitHub says of it, once asked, is of the pull request linked, not of a second one.
    app.wait_for("text:PR #12 is ready to merge")?;
    app.wait_for("id:open-pull-request")?;
    app.press("id:open-pull-request")?;
    app.wait_for("id:stage >> id:gh-detail")?;
    app.wait_for("id:stage >> text:Agent review")?;
    app.wait_for("id:stage >> text:/^tide-tables #12 /")?;
    app.press("id:stage >> label:Fill the window")?;
    app.wait_for("id:stage >> label:Back to a window")?;
    app.press("id:stage >> label:Back to a window")?;
    app.press("id:stage >> label:Browse all PRs and issues")?;
    app.wait_for_gone("id:gh-detail", GONE)?;
    app.wait_for(&format!("{VIEW} >> text:Agent review"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    // The session linked to it carries it on, rather than a new one.
    assert_eq!(app.screen().count("id:gh-more")?, 0, "no overflow menu when all actions are on the row");
    app.press(&format!("{VIEW} >> text:Work on PR"))?;
    app.wait_for_gone(VIEW, GONE)?;
    app.wait_for("text:/Carry on GitHub PR #12/")?;
    let sessions = icebow_client::list_sessions(&icebow_client::Host::Here(bench.home.clone()), true)
        .map_err(|why| why.to_string())?;
    assert_eq!(sessions.len(), 1, "no other session is started");
    Ok(())
}

#[test]
fn a_pull_request_whose_checks_have_not_started_is_left_to_merge_once_they_pass() -> Result<(), String> {
    let mut bench = Bench::new("github-checks-to-come");
    bench.use_fake_gh();
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    let folder = bench.home.join("code").join("tide-tables");
    let commits = |rollup: serde_json::Value| {
        // Its commit was made just now, as the test began.
        let made = git(&folder, &["show", "--no-patch", "--format=%cI", "HEAD"]);
        serde_json::json!({ "nodes": [{ "commit": { "committedDate": made, "statusCheckRollup": rollup } }] })
    };
    let told = serde_json::json!({ "data": {
        "viewer": { "login": "ada" },
        "repository": {
            "recent": { "nodes": [{ "commits": commits(serde_json::json!({ "state": "SUCCESS" })) }] },
            "pullRequest": {
                "number": 12,
                "title": "Fix the Tuesday times",
                "url": "https://github.com/ada/tide-tables/pull/12",
                "state": "OPEN",
                "headRefName": "tide-fix",
                "baseRefName": "main",
                "headRefOid": git(&folder, &["rev-parse", "HEAD"]),
                "mergeable": "MERGEABLE",
                "author": { "login": "ada" },
                "commits": commits(serde_json::Value::Null)
            }
        }
    } });
    std::fs::write(folder.join(".git/fake-graphql.json"), told.to_string()).unwrap();
    app.wait_for("label:Work in tide-tables")?;
    app.press("label:Work in tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;
    let link = icebow_proto::Call::GitHubLink {
        session: bench.session_id(1),
        link: icebow_proto::GitHubLink {
            kind: icebow_proto::GitHubKind::PullRequest,
            number: 12,
            title: "Fix the Tuesday times".into(),
            url: "https://github.com/ada/tide-tables/pull/12".into(),
            state: "open".into(),
            repo: "ada/tide-tables".into(),
            ..icebow_proto::GitHubLink::default()
        },
    };
    let linked = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        icebow_client::ask_once(&bench.home, link.clone()).is_ok()
    });
    assert!(linked, "the host never linked #12");

    app.wait_for("id:open-pull-request")?;
    app.press("id:open-pull-request")?;
    app.wait_for("id:stage >> text:Checks")?;
    app.press("id:stage >> text:Checks")?;
    app.wait_for("id:stage >> text:Waiting for checks to start\u{2026}")?;
    app.wait_for("id:stage >> text:Auto-merge")?;
    assert_eq!(app.screen().count("id:stage >> id:gh-more")?, 1, "Merge now is in the overflow menu");
    app.press("id:stage >> text:Auto-merge")?;
    app.wait_for("id:stage >> id:gh-foot-panel >> text:Auto-merge")?;
    app.press("id:stage >> id:gh-foot-panel >> text:Auto-merge")?;
    app.wait_for("id:stage >> text:Merges when checks pass")?;
    assert_eq!(app.screen().count("id:stage >> id:gh-more")?, 0, "no overflow menu once auto-merging");
    assert!(!folder.join(".git/fake-merged").exists(), "it waits for its checks");
    Ok(())
}

#[test]
fn all_pull_requests_linked_to_a_session_display_under_the_line_and_open_individually() -> Result<(), String> {
    let mut bench = Bench::new("github-multi-pr-chips");
    bench.use_fake_gh();
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "storefront", true);
    app.wait_for("label:Work in storefront")?;
    app.press("label:Work in storefront")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;
    let s1 = bench.session_id(1);

    let link_pr = |number: u64, title: &str| icebow_proto::Call::GitHubLink {
        session: s1.clone(),
        link: icebow_proto::GitHubLink {
            kind: icebow_proto::GitHubKind::PullRequest,
            number,
            title: title.into(),
            url: format!("https://github.com/ada/storefront/pull/{number}"),
            state: "open".into(),
            repo: "ada/storefront".into(),
            head_sha: None,
            draft: false,
            ..icebow_proto::GitHubLink::default()
        },
    };
    for (number, title) in [(12, "Fix the Tuesday times"), (13, "Revert \"Fix the Tuesday times\"")] {
        let linked = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            icebow_client::ask_once(&bench.home, link_pr(number, title)).is_ok()
        });
        assert!(linked, "the host never linked #{number}");
    }

    app.wait_for("id:open-pull-requests >> text:/^2 open PRs$/")?;

    app.press("id:open-pull-requests")?;
    app.wait_for("id:pull-requests-picker >> text:Fix the Tuesday times")?;
    app.press("id:pull-requests-picker >> text:Fix the Tuesday times")?;
    app.wait_for("id:stage >> id:gh-detail")?;
    app.wait_for("id:stage >> text:/^storefront #12 /")?;

    app.press("id:open-pull-requests")?;
    app.wait_for("id:pull-requests-picker >> text:/Revert/")?;
    app.press("id:pull-requests-picker >> text:/Revert/")?;
    app.wait_for("id:stage >> text:/^storefront #13 /")?;
    Ok(())
}

#[test]
fn a_merge_asks_for_its_title_and_method_and_leaves_the_footer_as_it_was_when_cancelled() -> Result<(), String> {
    let foot_height = |app: &Headless| -> Result<f32, String> {
        let sel = format!("{VIEW} >> id:gh-detail-foot");
        Ok(app.screen().layout(&sel)?.ok_or_else(|| format!("{sel} is laid out nowhere"))?.bounds.size.height.0)
    };

    for (name, picks_method, make_app) in [
        ("desktop", true, (|b: &Bench| b.mac(PANES)) as fn(&Bench) -> Headless),
        ("phone", false, (|b: &Bench| b.touch(COLUMN)) as fn(&Bench) -> Headless),
    ] {
        let mut bench = Bench::new(&format!("github-merge-footer-{name}"));
        bench.use_fake_gh();
        let _host = bench.host(5);
        on_github(&bench, "tide-tables", true);
        let mut app = make_app(&bench);
        if picks_method {
            app.wait_for("text:tide-tables")?;
        } else {
            app.wait_for("Nothing here yet")?;
            app.wait_for("id:open-github")?;
        }
        app.press("id:open-github")?;
        app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))
            .map_err(|e| format!("{name}: {e}"))?;
        app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
        app.wait_for(&format!("{VIEW} >> text:Merge PR"))?;

        let resting = foot_height(&app)?;
        app.press(&format!("{VIEW} >> text:Merge PR"))?;
        app.wait_for(&format!("{VIEW} >> text:Confirm merge"))?;
        app.wait_for(&format!("{VIEW} >> text:Squash into main"))?;
        app.wait_for(&format!("{VIEW} >> label:Commit title"))?;
        let confirming = foot_height(&app)?;

        if picks_method {
            app.press(&format!("{VIEW} >> label:Merge method: Squash"))?;
            app.wait_for("label:Merge method: Merge")?;
            app.press("label:Merge method: Merge")?;
            app.wait_for(&format!("{VIEW} >> text:Merge into main"))?;
            let after_method = foot_height(&app)?;
            assert_eq!(
                confirming, after_method,
                "{name}: footer height changed after switching merge method ({confirming} -> {after_method})"
            );
        }

        app.press(&format!("{VIEW} >> text:Cancel"))?;
        app.wait_for(&format!("{VIEW} >> text:Merge PR"))?;
        let cancelled = foot_height(&app)?;
        assert_eq!(
            resting, cancelled,
            "{name}: footer height changed after cancelling merge ({resting} -> {cancelled})"
        );
    }
    Ok(())
}

#[test]
fn on_a_tablet_swiping_the_github_list_collapses_it_and_edge_swipe_reveals_it() -> Result<(), String> {
    let mut bench = Bench::new("github-tablet-swipes");
    bench.use_fake_gh();
    let _host = bench.host(5);
    let mut app = bench.touch(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    app.wait_for("label:Where: tide-tables")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    // Before picking an item, swiping left does not strand the user on an empty placeholder.
    app.drag(
        "id:github-list-pane",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    // Once a PR is picked, swiping left across the list collapses it for full-width reading.
    app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:Agent review"))?;
    app.drag(
        "id:github-list-pane",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for("id:github-list-edge")?;
    app.wait_for_gone("id:github-list-pane", GONE)?;
    app.wait_for(&format!("{VIEW} >> text:Agent review"))?;

    // Swiping left on the PR detail body advances Conversation -> Checks.
    app.drag(
        "id:gh-pr-tabs-body",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for(&format!("{VIEW} >> label:/^test: /"))?;

    // Swiping right from the leading edge brings the list column back.
    app.drag(
        "id:github-list-edge",
        nsh_engine::Point::new(Points(180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for("id:github-list-pane")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    Ok(())
}

#[test]
fn on_a_phone_github_detail_pushes_on_nav_stack_and_supports_tab_swipe() -> Result<(), String> {
    let mut bench = Bench::new("github-phone-swipes");
    bench.use_fake_gh();
    let _host = bench.host(5);
    on_github(&bench, "tide-tables", true);
    let mut app = bench.touch(PHONE);
    app.wait_for("id:open-github")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:Agent review"))?;
    app.wait_for("id:gh-pr-tabs-body")?;

    // Swiping left advances Conversation -> Checks; swiping right returns to Conversation.
    app.drag(
        "id:gh-pr-tabs-body",
        nsh_engine::Point::new(Points(-160.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for(&format!("{VIEW} >> label:/^test: /"))?;
    app.drag(
        "id:gh-pr-tabs-body",
        nsh_engine::Point::new(Points(160.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for_gone(&format!("{VIEW} >> label:/^test: /"), GONE)?;

    // Closing the sheet leaves GitHub cleanly.
    app.press("id:close-result")?;
    app.wait_for_gone(VIEW, GONE)?;
    Ok(())
}
