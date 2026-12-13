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
    let bench = Bench::new("github-stays");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    on_github(&bench, "harbour-lights", false);
    app.wait_for("label:Work in harbour-lights")?;
    let faded = fades(&mut app);
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Project: All projects"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:Pick a pull request to see it here."))?;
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
    opened.shows(&mut app, "label:Issue #18: Support dark theme")?;
    app.press(&format!("{VIEW} >> label:Issue #18: Support dark theme"))?;
    opened.shows(&mut app, "text:Work on issue")?;
    opened.shows(&mut app, "label:Issue #18: Support dark theme")?;
    app.press(&format!("{VIEW} >> label:Project: tide-tables"))?;
    app.press("label:Project: All projects")?;
    opened.shows(&mut app, "text:Work on issue")?;
    app.press("label:Back to sessions")?;
    app.wait_for_gone(VIEW, GONE)
}

#[test]
fn without_room_beside_the_list_an_item_opens_instead_of_it_and_back_returns_to_it() -> Result<(), String> {
    let bench = Bench::new("github-narrow");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    on_github(&bench, "tide-tables", true);
    let mut app = bench.mac(COLUMN);
    app.wait_for("id:open-github")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:Review PR"))?;
    app.wait_for_gone(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"), GONE)?;
    app.press("label:Back to sessions")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press("label:Back to sessions")?;
    app.wait_for_gone(VIEW, GONE)
}

#[test]
fn a_pull_request_merged_in_the_github_view_stays_there_to_delete_its_branch_or_revert_it() -> Result<(), String> {
    let bench = Bench::new("github-merged");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    let folder = bench.home.join("code").join("tide-tables");
    git(&folder, &["branch", "tide-fix"]);
    let faded = fades(&mut app);
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:No conflicts with main"))?;
    faded.lock().unwrap().clear();
    let opened = Opened { view: app.screen().id(VIEW)?, faded };
    app.press(&format!("{VIEW} >> text:Merge PR"))?;
    app.press(&format!("{VIEW} >> text:Confirm merge"))?;
    opened.shows(&mut app, "text:Merged into main")?;
    opened.shows(&mut app, "text:Its branch, tide-fix, can be deleted.")?;
    assert!(folder.join(".git/fake-merged").exists(), "it merged on GitHub");

    app.press(&format!("{VIEW} >> text:Delete branch"))?;
    opened.shows(&mut app, "text:Its branch, tide-fix, is deleted.")?;
    assert!(folder.join(".git/fake-branch-deleted").exists(), "the branch is deleted on GitHub");
    assert_eq!(git(&folder, &["branch", "--list", "tide-fix"]), "", "and here, holding nothing more");
    app.wait_for_gone(&format!("{VIEW} >> text:Delete branch"), GONE)?;

    app.press(&format!("{VIEW} >> text:Revert"))?;
    opened.shows(&mut app, "text:/^#13 Revert/")?;
    opened.shows(&mut app, "text:Merge PR")?;
    assert!(folder.join(".git/fake-reverted").exists(), "a pull request reverting it is opened on GitHub");
    Ok(())
}

#[test]
fn merge_conflicts_wake_the_agent_automatically_without_an_offer_card() -> Result<(), String> {
    let bench = Bench::new("github-conflict-auto-wake");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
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
    let watch = alton_proto::Call::GitHubWatchPr {
        session: alton_proto::SessionId("w1".into()),
        number: Some(12),
        auto_wake: Some(false),
        watch: true,
    };
    // Asked as the agent would, once the session is there with its folder.
    let watched = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        alton_client::ask_once(&bench.home, watch.clone()).is_ok()
    });
    assert!(watched, "the host never watched #12");

    // Even with auto_wake disabled, conflicts wake the agent directly without showing an offer card.
    app.wait_for_within("text:/PR #12 now has merge conflicts with main/", Duration::from_secs(20))?;
    assert_eq!(app.screen().count("text:/^Resolve conflicts$/")?, 0, "no conflict question card should appear");
    let _ = std::fs::remove_file(&conflicting);
    Ok(())
}

#[test]
fn on_a_wide_tablet_sheet_the_github_controls_align_inside_the_list_header_and_truncate_long_names()
-> Result<(), String> {
    let bench = Bench::new("github-tablet-bounds");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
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
    let kind = bounds(&app, &format!("{VIEW} >> label:GitHub kind"))?;
    let issues_tab = bounds(&app, &format!("{VIEW} >> label:GitHub kind >> role:tab >> nth=1"))?;
    let filter = bounds(&app, &format!("{VIEW} >> label:Filter\u{2026}"))?;
    let state = bounds(&app, &format!("{VIEW} >> label:Item state"))?;
    let row = bounds(&app, &format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    let project_right = project.origin.x.0 + project.size.width.0;
    let kind_right = kind.origin.x.0 + kind.size.width.0;
    let issues_tab_right = issues_tab.origin.x.0 + issues_tab.size.width.0;
    let state_right = state.origin.x.0 + state.size.width.0;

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
        (kind_right - state_right).abs() < 1.0,
        "GitHub kind right edge ({kind_right}) should align with Open / All right edge ({state_right})"
    );
    assert!(
        (kind_right - issues_tab_right - 3.0).abs() < 1.0,
        "Issues tab right edge ({issues_tab_right}) should fill to the 3px inner padding of GitHub kind ({kind_right})"
    );
    assert!(
        state_right <= list_right,
        "Open / All ({state:?}) must stay inside the 340px list pane (right edge {list_right})"
    );
    assert!(
        row.origin.x.0 + row.size.width.0 <= list_right,
        "list row ({row:?}) must stay inside the 340px list pane (right edge {list_right})"
    );
    Ok(())
}

#[test]
fn on_a_phone_the_github_kind_segmented_control_expands_to_align_with_open_all_below() -> Result<(), String> {
    let bench = Bench::new("github-phone-align");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    on_github(&bench, "tide-tables", true);
    on_github(&bench, "harbour-lights", false);
    let mut app = bench.touch(PHONE);
    app.wait_for("Nothing here yet")?;
    app.wait_for("id:open-github")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Project: All projects"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;

    let bounds = |app: &Headless, sel: &str| -> Result<Bounds<Points>, String> {
        Ok(app.screen().layout(sel)?.ok_or_else(|| format!("{sel} is laid out nowhere"))?.bounds)
    };
    let project = bounds(&app, &format!("{VIEW} >> label:Project: All projects"))?;
    let kind = bounds(&app, &format!("{VIEW} >> label:GitHub kind"))?;
    let state = bounds(&app, &format!("{VIEW} >> label:Item state"))?;
    let issues_tab = bounds(&app, &format!("{VIEW} >> label:GitHub kind >> role:tab >> nth=1"))?;

    let kind_right = kind.origin.x.0 + kind.size.width.0;
    let state_right = state.origin.x.0 + state.size.width.0;
    let issues_tab_right = issues_tab.origin.x.0 + issues_tab.size.width.0;

    assert!(
        (project.origin.y.0 - kind.origin.y.0).abs() < 2.0,
        "project picker ({project:?}) and GitHub kind ({kind:?}) should share the top row"
    );
    assert!(
        (kind_right - state_right).abs() < 1.0,
        "GitHub kind right edge ({kind_right}) should align with Open / All right edge ({state_right})"
    );
    assert!(
        (kind_right - issues_tab_right - 3.0).abs() < 1.0,
        "Issues tab right edge ({issues_tab_right}) should fill to the 3px inner padding of GitHub kind ({kind_right})"
    );
    Ok(())
}

#[test]
fn the_pull_request_chip_under_the_line_opens_the_built_in_github_view() -> Result<(), String> {
    let bench = Bench::new("github-pr-chip");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    app.wait_for("label:Work in tide-tables")?;
    app.press("label:Work in tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;
    let link = alton_proto::Call::GitHubLink {
        session: alton_proto::SessionId("w1".into()),
        link: alton_proto::GitHubLink {
            kind: alton_proto::GitHubKind::PullRequest,
            number: 12,
            title: "Fix the Tuesday times".into(),
            url: "https://github.com/ada/tide-tables/pull/12".into(),
            state: "open".into(),
            repo: "ada/tide-tables".into(),
            head_sha: None,
            draft: false,
        },
    };
    let linked = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        alton_client::ask_once(&bench.home, link.clone()).is_ok()
    });
    assert!(linked, "the host never linked #12");

    app.wait_for("id:open-pull-request")?;
    app.press("id:open-pull-request")?;
    app.wait_for("id:stage >> id:gh-detail")?;
    app.wait_for("id:stage >> text:Review PR")?;
    app.wait_for("id:stage >> text:/#12 Fix the Tuesday times/")?;
    app.press("id:stage >> label:Fill the window")?;
    app.wait_for("id:stage >> label:Back to a window")?;
    app.press("id:stage >> label:Back to a window")?;
    app.press("id:stage >> label:Browse all PRs and issues")?;
    app.wait_for_gone("id:gh-detail", GONE)?;
    app.wait_for(&format!("{VIEW} >> text:Review PR"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    Ok(())
}

#[test]
fn the_pull_request_chip_opens_built_in_github_view_when_pr_url_has_renamed_repo() -> Result<(), String> {
    let bench = Bench::new("github-pr-chip-renamed");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    app.wait_for("label:Work in tide-tables")?;
    app.press("label:Work in tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;
    let link = alton_proto::Call::GitHubLink {
        session: alton_proto::SessionId("w1".into()),
        link: alton_proto::GitHubLink {
            kind: alton_proto::GitHubKind::PullRequest,
            number: 12,
            title: "Fix the Tuesday times".into(),
            url: "https://github.com/ada/tide-tables-renamed/pull/12".into(),
            state: "open".into(),
            repo: "ada/tide-tables".into(),
            head_sha: None,
            draft: false,
        },
    };
    let linked = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        alton_client::ask_once(&bench.home, link.clone()).is_ok()
    });
    assert!(linked, "the host never linked #12");

    app.wait_for("id:open-pull-request")?;
    app.press("id:open-pull-request")?;
    app.wait_for("id:stage >> id:gh-detail")?;
    app.wait_for("id:stage >> text:Review PR")?;
    app.wait_for("id:stage >> text:/#12 Fix the Tuesday times/")?;
    app.press("id:stage >> label:Close pull request")?;
    app.wait_for_gone("id:gh-detail", GONE)?;
    Ok(())
}

#[test]
fn all_pull_requests_linked_to_a_session_display_under_the_line_and_open_individually() -> Result<(), String> {
    let bench = Bench::new("github-multi-pr-chips");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    app.wait_for("label:Work in tide-tables")?;
    app.press("label:Work in tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look over the tide times")?;

    let link_pr = |number: u64, title: &str| alton_proto::Call::GitHubLink {
        session: alton_proto::SessionId("w1".into()),
        link: alton_proto::GitHubLink {
            kind: alton_proto::GitHubKind::PullRequest,
            number,
            title: title.into(),
            url: format!("https://github.com/ada/tide-tables/pull/{number}"),
            state: "open".into(),
            repo: "ada/tide-tables".into(),
            head_sha: None,
            draft: false,
        },
    };
    for (number, title) in [(12, "Fix the Tuesday times"), (13, "Revert \"Fix the Tuesday times\"")] {
        let linked = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            alton_client::ask_once(&bench.home, link_pr(number, title)).is_ok()
        });
        assert!(linked, "the host never linked #{number}");
    }

    app.wait_for("label:Pull request, PR #12")?;
    app.wait_for("label:Pull request, PR #13")?;

    app.press("label:Pull request, PR #12")?;
    app.wait_for("id:stage >> id:gh-detail")?;
    app.wait_for("id:stage >> text:/#12 Fix the Tuesday times/")?;

    app.press("label:Pull request, PR #13")?;
    app.wait_for("id:stage >> text:/#13 Revert/")?;
    Ok(())
}

#[test]
fn confirming_a_merge_keeps_the_footer_height_and_updates_the_method() -> Result<(), String> {
    let gh = built("examples/fake_gh");

    let foot_height = |app: &Headless| -> Result<f32, String> {
        let sel = format!("{VIEW} >> id:gh-detail-foot");
        Ok(app.screen().layout(&sel)?.ok_or_else(|| format!("{sel} is laid out nowhere"))?.bounds.size.height.0)
    };

    for (name, check_popover, make_app) in [
        ("desktop", true, (|b: &Bench| b.mac(PANES)) as fn(&Bench) -> Headless),
        ("phone", false, (|b: &Bench| b.touch(COLUMN)) as fn(&Bench) -> Headless),
    ] {
        let bench = Bench::new(&format!("github-merge-footer-{name}"));
        let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
        let _host = bench.host(5);
        on_github(&bench, "tide-tables", true);
        let mut app = make_app(&bench);
        if check_popover {
            app.wait_for("text:tide-tables")?;
        } else {
            app.wait_for("Nothing here yet")?;
            app.wait_for("id:open-github")?;
        }
        app.press("id:open-github")?;
        app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))
            .map_err(|e| format!("{name}: {e}"))?;
        app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
        app.wait_for(&format!("{VIEW} >> text:No conflicts with main"))?;

        let resting = foot_height(&app)?;
        app.press(&format!("{VIEW} >> text:Merge PR"))?;
        app.wait_for(&format!("{VIEW} >> text:Confirm merge"))?;
        app.wait_for(&format!("{VIEW} >> text:Squash into main"))?;
        let confirming = foot_height(&app)?;
        assert_eq!(
            resting, confirming,
            "{name}: footer height jumped when entering merge confirmation ({resting} -> {confirming})"
        );

        if check_popover {
            app.press(&format!("{VIEW} >> label:Merge method: Squash"))?;
            app.wait_for("label:Merge method: Merge")?;
            app.press("label:Merge method: Merge")?;
            app.wait_for(&format!("{VIEW} >> text:Merge into main"))?;
            let after_method = foot_height(&app)?;
            assert_eq!(
                resting, after_method,
                "{name}: footer height changed after switching merge method ({resting} -> {after_method})"
            );
        }

        app.press(&format!("{VIEW} >> text:Cancel"))?;
        app.wait_for(&format!("{VIEW} >> text:No conflicts with main"))?;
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
    let bench = Bench::new("github-tablet-swipes");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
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
    app.wait_for(&format!("{VIEW} >> text:Review PR"))?;
    app.drag(
        "id:github-list-pane",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for("id:github-list-edge")?;
    app.wait_for_gone("id:github-list-pane", GONE)?;
    app.wait_for(&format!("{VIEW} >> text:Review PR"))?;

    // Swiping left on the PR detail body advances Conversation -> Checks.
    app.drag(
        "id:gh-pr-tabs-body",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for(&format!("{VIEW} >> text:All 1 check passed"))?;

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
    let bench = Bench::new("github-phone-swipes");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    on_github(&bench, "tide-tables", true);
    let mut app = bench.touch(PHONE);
    app.wait_for("id:open-github")?;
    app.press("id:open-github")?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.press(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    app.wait_for(&format!("{VIEW} >> text:Review PR"))?;
    app.wait_for("id:gh-pr-tabs-body")?;

    // Swiping left advances Conversation -> Checks; swiping right returns to Conversation.
    app.drag(
        "id:gh-pr-tabs-body",
        nsh_engine::Point::new(Points(-160.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for(&format!("{VIEW} >> text:All 1 check passed"))?;
    app.drag(
        "id:gh-pr-tabs-body",
        nsh_engine::Point::new(Points(160.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    app.wait_for_gone(&format!("{VIEW} >> text:All 1 check passed"), GONE)?;

    // Closing the sheet leaves GitHub cleanly.
    app.press("id:close-result")?;
    app.wait_for_gone(VIEW, GONE)?;
    Ok(())
}
