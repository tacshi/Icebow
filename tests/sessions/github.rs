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
    app.press(&format!("{VIEW} >> role:button[tide-tables]"))?;
    app.wait_for(&format!("{VIEW} >> label:Pull request #12: Fix the Tuesday times"))?;
    let view = app.screen().id(VIEW)?;
    assert!(faded.lock().unwrap().contains(&view), "the GitHub view fades in as it opens");
    faded.lock().unwrap().clear();
    let opened = Opened { view, faded };
    app.press(&format!("{VIEW} >> role:button[harbour-lights]"))?;
    opened.shows(&mut app, "text:No matching pull requests.")?;
    app.press(&format!("{VIEW} >> text:Issues"))?;
    opened.shows(&mut app, "label:Issue #18: Support dark theme")?;
    app.press(&format!("{VIEW} >> label:Issue #18: Support dark theme"))?;
    opened.shows(&mut app, "text:Work on issue")?;
    app.press("label:Back to sessions")?;
    opened.shows(&mut app, "label:Issue #18: Support dark theme")?;
    app.press("label:Back to sessions")?;
    app.wait_for_gone(VIEW, GONE)
}
