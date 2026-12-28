//! What follows a push a turn made: the offer to watch its CI, or to open a pull request for its
//! branch, and the checks followed after.

use crate::*;

const NEEDS_YOU: &str = "id:inbox >> text:/^Needs you$/";

const LISTED_DONE: &str = "id:inbox >> text:/^Done$/";

#[test]
fn the_offer_to_watch_a_pushs_ci_waits_under_needs_you_and_its_cross_ignores_it_and_nothing_is_watched()
-> Result<(), String> {
    let mut bench = Bench::new("ci-ignored");
    bench.use_fake_gh();
    bench.use_fake_ci("failure");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    say(&mut app, "Note it and push")?;
    app.wait_for("text:/^Watch the CI of this push\\?$/")?;
    app.wait_for(&format!("{NEEDS_YOU} >> nth=0"))?;
    assert_eq!(app.screen().count(NEEDS_YOU)?, 2, "the group's name, and its row's");
    assert_eq!(app.screen().count(LISTED_DONE)?, 0, "it waits on the person, as one that asks does");
    app.press("label:Ignore")?;
    app.wait_for_gone("text:/^Watch the CI of this push\\?$/", GONE)?;
    app.wait_for(LISTED_DONE)?;
    assert_eq!(app.screen().count(NEEDS_YOU)?, 0, "once ignored, nothing waits on the person");
    app.wait_for("label:/^Changes: /")?;
    assert_eq!(app.screen().count(RESULTS)?, 0, "an ignored offer leaves nothing in results");
    assert_eq!(app.screen().count("label:/^Checks, /")?, 0, "an ignored offer watches nothing");
    Ok(())
}

#[test]
fn a_push_asks_to_watch_its_ci_and_once_agreed_a_failure_shows_and_fixing_it_waits_in_the_line() -> Result<(), String> {
    let mut bench = Bench::new("ci");
    bench.use_fake_gh();
    bench.use_fake_ci("failure");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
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
    app.press_key("Tab")?;
    app.press("label:Send")?;
    app.wait_for("text:/^You said: Fix CI/")?;
    app.wait_for("text:/Icebow: CI failed for [0-9a-f]{7} on main, which you pushed: daemon \\(windows-latest\\)/")?;
    Ok(())
}

#[test]
fn a_branch_pushed_offers_a_pull_request_that_its_agent_opens_and_whose_checks_show_in_its_results()
-> Result<(), String> {
    let mut bench = Bench::new("ci-pr");
    bench.use_fake_gh();
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Note it and push")?;
    app.wait_for("text:/^Open a pull request for this branch\\?$/")?;
    app.wait_for("text:/^Pushed [0-9a-f]{7} to w-[a-z0-9]{6}$/")?;
    assert_eq!(app.screen().count("text:/^Watch the CI of this push\\?$/")?, 0, "a branch's push offers no CI");
    app.press("text:/^Open PR$/")?;
    app.wait_for_gone("text:/^Open a pull request for this branch\\?$/", GONE)?;
    app.wait_for("text:/^Open a pull request for (w-[a-z0-9]{6}|\u{fffc})\\.$/")?;
    results(&mut app)?;
    app.wait_for_within(
        "id:results >> label:/^Pull request, #7 \u{b7} (Running|Passed|Failed)$/",
        Duration::from_secs(20),
    )?;
    app.press("id:results >> label:/^Pull request, #7/")?;
    let opened = app.screen().opened_urls().last().cloned().unwrap_or_default();
    assert_eq!(opened, "https://github.com/ada/storefront/pull/7", "its line opens the pull request");
    Ok(())
}

#[test]
fn a_person_commits_puts_aside_and_discards_a_sessions_changes_themselves() -> Result<(), String> {
    let mut bench = Bench::new("git-acts");
    bench.use_fake_gh();
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.pushed_repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Please note it")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("id:files-button")?;
    app.wait_for("id:stage >> label:Changes, 2")?;
    app.press("id:files-tab-changes")?;
    app.wait_for("id:git-acts >> text:/^2 not committed$/")?;

    app.press("id:git-acts >> label:Put changes aside")?;
    app.wait_for("id:git-acts >> text:/^Changes put aside$/")?;
    app.press("id:git-acts >> text:/^Bring back changes$/")?;
    app.wait_for("id:git-acts >> text:/^2 not committed$/")?;
    app.wait_for("id:stage >> text:/^notes\\.txt$/")?;

    let both = "id:git-acts >> text:/^Commit and push$/";
    app.wait_until("the changes to be back", GONE, |screen| screen.enabled(both).unwrap_or(false))?;
    app.press(both)?;
    app.wait_for_gone("id:git-acts", Duration::from_secs(20))?;
    let remote = bench.home.join("tide-tables.git");
    let said = git(&remote, &["log", "-1", "--all", "--format=%s"]);
    assert_eq!(said, "Please note it", "named after the session");
    Ok(())
}
