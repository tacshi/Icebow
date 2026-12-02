//! What follows a push a turn made: the offer to watch its CI, or to open a pull request for its
//! branch, and the checks followed after.

use super::*;

const NEEDS_YOU: &str = "id:inbox >> text:/^Needs you$/";

const LISTED_DONE: &str = "id:inbox >> text:/^Done$/";

#[test]
fn the_offer_to_watch_a_pushs_ci_waits_under_needs_you_and_its_cross_ignores_it_and_nothing_is_watched()
-> Result<(), String> {
    let bench = Bench::new("ci-ignored");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str()), ("GANNET_FAKE_CI", "failure".as_ref())]);
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(ON_MAIN)?;
    done_choosing(&mut app)?;
    say(&mut app, "Note it and push")?;
    app.wait_for("text:/^Watch the CI of this push\\?$/")?;
    app.wait_for(&format!("{NEEDS_YOU} >> nth=0"))?;
    assert_eq!(app.screen().count(NEEDS_YOU)?, 2, "the group's name, and its row's");
    assert_eq!(app.screen().count(LISTED_DONE)?, 0, "it waits on the person, as one that asks does");
    app.press("label:Ignore")?;
    app.wait_for_gone("text:/^Watch the CI of this push\\?$/", GONE)?;
    app.wait_for(LISTED_DONE)?;
    assert_eq!(app.screen().count(NEEDS_YOU)?, 0, "once ignored, nothing waits on the person");
    results(&mut app)?;
    app.wait_for("label:/^Changes, /")?;
    assert_eq!(app.screen().count("label:/^Checks, /")?, 0, "an ignored offer watches nothing");
    Ok(())
}

#[test]
fn a_push_asks_to_watch_its_ci_and_once_agreed_a_failure_shows_and_fixing_it_waits_in_the_line() -> Result<(), String> {
    let bench = Bench::new("ci");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str()), ("GANNET_FAKE_CI", "failure".as_ref())]);
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(ON_MAIN)?;
    done_choosing(&mut app)?;
    say(&mut app, "Note it and push")?;
    app.wait_for("text:/^Watch the CI of this push\\?$/")?;
    app.wait_for("text:/^Pushed [0-9a-f]{7} to main$/")?;
    assert_eq!(app.screen().count("label:/^Checks, /")?, 0, "nothing is watched before the person agrees");
    app.press("text:/^Watch CI$/")?;
    app.wait_for_gone("text:/^Watch the CI of this push\\?$/", GONE)?;
    app.wait_for_within("text:Fix CI", Duration::from_secs(20))?;
    results(&mut app)?;
    app.wait_for("label:Checks, Failed")?;
    app.press("label:Checks, Failed")?;
    app.wait_for_gone("id:results", GONE)?;
    let opened = app.screen().opened_urls().last().cloned().unwrap_or_default();
    assert_eq!(opened, "https://github.com/ada/storefront/actions/runs/77");
    app.press("text:Use")?;
    app.press("label:Send")?;
    app.wait_for("text:/^You said: Fix CI/")?;
    app.wait_for("text:/Gannet: CI failed for [0-9a-f]{7} on main, which you pushed: daemon \\(windows-latest\\)/")?;
    Ok(())
}

#[test]
fn a_branch_pushed_offers_a_pull_request_that_its_agent_opens_and_whose_checks_show_in_its_results()
-> Result<(), String> {
    let bench = Bench::new("ci-pr");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str())]);
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(ON_MAIN)?;
    app.press_key("Escape")?;
    from_main(&mut app)?;
    say(&mut app, "Note it and push")?;
    app.wait_for("text:/^Open a pull request for this branch\\?$/")?;
    app.wait_for("text:/^Pushed [0-9a-f]{7} to gannet.w[0-9]+$/")?;
    assert_eq!(app.screen().count("text:/^Watch the CI of this push\\?$/")?, 0, "a branch's push offers no CI");
    app.press("text:/^Open PR$/")?;
    app.wait_for_gone("text:/^Open a pull request for this branch\\?$/", GONE)?;
    app.wait_for("text:/^Open a pull request for gannet.w[0-9]+\\.$/")?;
    results(&mut app)?;
    app.wait_for_within(
        "id:results >> label:/^Checks, PR #7 \u{b7} (Running|Passed|Failed)$/",
        Duration::from_secs(20),
    )?;
    app.press("id:results >> label:/^Checks, PR #7/")?;
    let opened = app.screen().opened_urls().last().cloned().unwrap_or_default();
    assert_eq!(opened, "https://github.com/ada/storefront/pull/7", "its line opens the pull request");
    Ok(())
}
