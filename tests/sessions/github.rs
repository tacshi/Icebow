//! The GitHub view: the pull requests and issues of the host's projects on GitHub, and one of them
//! opened.

use std::sync::{Arc, Mutex};

use nsh_core::{MountItem, animation::AnimationProp};

use super::*;

/// The GitHub view, over the sessions.
const VIEW: &str = "id:result";

/// Adds `code/<name>`, a repository whose `origin` is on GitHub, as a project; `fake_gh` lists an
/// open pull request for it when `pulls`.
fn on_github(bench: &Bench, name: &str, pulls: bool) {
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
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    on_github(&bench, "harbour-lights", false);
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
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    app.press("id:open-github")?;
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
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    let folder = bench.home.join("code").join("tide-tables");
    git(&folder, &["branch", "tide-fix"]);
    let faded = fades(&mut app);
    app.press("id:open-github")?;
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
fn an_offer_to_resolve_a_pull_requests_conflicts_goes_once_the_agent_is_asked_to() -> Result<(), String> {
    let bench = Bench::new("github-offer");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str())]);
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    on_github(&bench, "tide-tables", true);
    let folder = bench.home.join("code").join("tide-tables");
    // The agent's pushes go to a folder here, not to GitHub.
    let remote = bench.home.join("tide-tables.git");
    git(&bench.home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&folder, &["config", "remote.origin.pushurl", remote.to_str().unwrap()]);
    std::fs::write(folder.join(".git/fake-conflicting"), "").unwrap();
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(ON_MAIN)?;
    done_choosing(&mut app)?;
    say(&mut app, "Look over the tide times")?;
    let watch = gannet_proto::Call::GitHubWatchPr {
        session: gannet_proto::SessionId("w1".into()),
        number: Some(12),
        auto_wake: Some(false),
        watch: true,
    };
    // Asked as the agent would, once the session is there with its folder.
    let watched = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        gannet_client::ask_once(&bench.home, watch.clone()).is_ok()
    });
    assert!(watched, "the host never watched #12");

    let offered = "text:/^PR #12 has merge conflicts$/";
    app.wait_for_within(offered, Duration::from_secs(20))?;
    app.press("text:/^Resolve conflicts$/")?;
    app.wait_for_gone(offered, GONE)?;
    app.wait_for("text:/^You said: Merge origin\\/main into this branch/")?;
    // The agent's push still conflicts: news, and offered again.
    app.wait_for_within(offered, Duration::from_secs(20))?;
    Ok(())
}
