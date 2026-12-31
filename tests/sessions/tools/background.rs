//! What an agent leaves running in the background: the chip under the Line while it runs, its
//! details and Stop, what is said once it ends, and the to-dos left meanwhile.

use crate::*;

/// How long what runs has run, beside its name in the chip.
const HOW_LONG: &str = "id:in-background >> text:/^· \\d/";

#[test]
fn on_a_phone_the_background_chip_stays_short_with_elapsed_time_inside_its_bounds() -> Result<(), String> {
    let bench = Bench::new("longname");
    let _host = bench.host_with_agent();
    let mut phone = bench.touch(PHONE);
    phone.wait_for("Nothing here yet")?;
    say(&mut phone, "Test everything in the background and keep it")?;
    let label = "id:in-background >> text:/^Background$/";
    phone.wait_for(label)?;
    let at = |app: &Headless, selector: &str| -> Result<Bounds<Points>, String> {
        Ok(app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is laid out nowhere"))?.bounds)
    };
    let right = |of: &Bounds<Points>| of.origin.x.0 + of.size.width.0;
    let (chip, said) = (at(&phone, "id:in-background")?, at(&phone, label)?);
    assert!(right(&chip) <= PHONE, "the chip {chip:?} stays on the phone");
    assert!(right(&said) <= right(&chip), "the label {said:?} stays inside the chip {chip:?}");
    phone.wait_for(HOW_LONG)?;
    let lasted = at(&phone, HOW_LONG)?;
    assert!(right(&said) <= lasted.origin.x.0, "the label {said:?} stays before how long {lasted:?}");
    assert!(right(&lasted) <= right(&chip), "how long {lasted:?} stays inside the chip {chip:?}");
    Ok(())
}

#[test]
fn what_an_agent_leaves_running_keeps_its_session_working_and_can_be_looked_at_and_stopped() -> Result<(), String> {
    let bench = Bench::new("background");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Build it in the background and keep it")?;
    app.wait_for("id:in-background >> text:/^Background$/")?;
    app.wait_for(HOW_LONG)?;
    app.hover("id:in-background")?;
    app.wait_for("id:background-chip-tooltip >> text:/^Build the app$/")?;
    app.wait_for("id:inbox >> text:/^In the background$/")?;
    app.wait_for(WORKING)?;
    app.press("id:in-background")?;
    app.wait_for("id:dialog >> text:/^Background Tasks$/")?;
    app.wait_for("id:dialog >> text:Build the app")?;
    app.wait_for("id:dialog >> text:/Linking/")?;
    app.press("id:dialog >> label:/^Stop: Build the app$/")?;
    app.wait_for("id:dialog >> text:/^Stopped/")?;
    app.press("id:dialog >> label:Close")?;
    app.wait_for_gone("id:dialog", GONE)?;
    app.wait_for_gone("id:in-background", GONE)?;
    results(&mut app)?;
    app.press("label:Background, Stopped · Build the app")?;
    app.wait_for("id:dialog >> text:/^Background Tasks$/")?;
    app.wait_for_gone("id:results", GONE)?;
    app.wait_for_gone(WORKING, GONE)?;
    Ok(())
}

#[test]
fn hovering_what_runs_in_the_background_shows_its_whole_command_inside_the_window() -> Result<(), String> {
    const HINT: &str = "id:background-task-hint";
    let bench = Bench::new("wholecommand");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Test everything in the background and keep it")?;
    app.wait_for("id:in-background")?;
    app.press("id:in-background")?;
    let row = "id:dialog >> label:/^Show what Rebuild host and agent/";
    app.wait_for(row)?;
    assert_eq!(app.screen().count(HINT)?, 0);
    app.hover(row)?;
    app.wait_for(&format!("{HINT} >> text:/^Rebuild host and agent, run unit and project session tests$/"))?;

    let bench = Bench::new("wholescript");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Run the script in the background and keep it")?;
    app.wait_for("id:in-background")?;
    app.press("id:in-background")?;
    let row = "id:dialog >> label:/^Show what python3/";
    app.wait_for(row)?;
    app.hover(row)?;
    app.wait_for(HINT)?;
    let at = |app: &Headless, selector: &str| -> Result<Bounds<Points>, String> {
        Ok(app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is laid out nowhere"))?.bounds)
    };
    let (hint, row) = (at(&app, HINT)?, at(&app, row)?);
    let bottom = |of: &Bounds<Points>| of.origin.y.0 + of.size.height.0;
    assert!(hint.size.height.0 > 200.0, "the hint {hint:?} shows many of the script's lines");
    assert!(hint.origin.y.0 >= 0.0 && bottom(&hint) <= 800.0, "the hint {hint:?} stays inside the window");
    assert!(
        bottom(&hint) <= row.origin.y.0 || hint.origin.y.0 >= bottom(&row),
        "the hint {hint:?} leaves its row {row:?} in sight"
    );
    Ok(())
}

#[test]
fn a_watch_the_agent_left_says_only_the_agent_sees_it_and_stops_it() -> Result<(), String> {
    let bench = Bench::new("watching");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Keep a watch on the deploy")?;
    app.wait_for("id:in-background")?;
    app.press("id:in-background")?;
    app.wait_for("id:dialog >> text:/^Watching/")?;
    app.wait_for("id:dialog >> text:What this one notices goes to the agent alone.")?;
    app.wait_for("id:dialog >> text:Only the agent can stop it.")?;
    assert_eq!(app.screen().count("id:dialog >> label:/^Stop: /")?, 0);
    assert_eq!(app.screen().count("id:dialog >> text:/^Looking/")?, 0);
    Ok(())
}

#[test]
fn what_runs_in_the_background_closes_with_escape_or_a_press_beside_it_and_its_session_stays() -> Result<(), String> {
    let bench = Bench::new("closing");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Build it in the background and keep it")?;
    app.wait_for("id:in-background")?;
    app.press("id:in-background")?;
    app.wait_for("id:dialog >> text:Build the app")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:dialog", GONE)?;
    app.wait_for("id:in-background")?;
    app.press("id:in-background")?;
    app.wait_for("id:dialog >> text:Build the app")?;
    app.press_at("id:backdrop", nsh_core::geometry::Point::new(Points(8.0), Points(8.0)))?;
    app.wait_for_gone("id:dialog", GONE)?;
    app.wait_for("id:in-background")?;
    Ok(())
}

#[test]
fn on_a_touch_screen_what_runs_in_the_background_opens_as_a_sheet_half_the_screen_tall() -> Result<(), String> {
    let bench = Bench::new("tasksheet");
    let _host = bench.host_with_agent();
    let mut app = bench.touch(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Build it in the background and keep it")?;
    app.wait_for("id:in-background")?;
    app.press("id:in-background")?;
    app.wait_for("id:result >> text:Build the app")?;
    assert_eq!(app.screen().sheet_detent("id:sheet")?, Some(nsh_core::SheetDetent::Medium));
    assert!(app.screen().sheet_grabber("id:sheet")?);
    assert_eq!(app.screen().count("id:dialog")?, 0);
    app.press("label:Back to sessions")?;
    app.wait_for_gone("id:sheet", GONE)?;
    app.wait_for("id:in-background")?;
    Ok(())
}

#[test]
fn an_agent_that_goes_on_by_itself_keeps_each_answer_in_its_session() -> Result<(), String> {
    let bench = Bench::new("onitsown");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Build it in the background")?;
    app.wait_for("text:/^Built\\. The build finished, so I went on and checked it\\.$/")?;
    let texts: Vec<String> = app.screen().texts().into_iter().map(str::to_owned).collect();
    let at = |start: &str| texts.iter().rposition(|text| text.starts_with(start));
    let (started, built) = (at("Started. The build runs"), at("Built. The build finished"));
    assert!(started.is_some() && started < built, "{texts:?}");
    assert_eq!(app.screen().count(FOLDED)?, 1);
    app.wait_for_gone("id:in-background", GONE)?;
    results(&mut app)?;
    app.wait_for("label:Background, Finished · Build the app")?;
    Ok(())
}

#[test]
fn the_to_dos_left_stay_above_the_line_while_what_the_agent_started_runs_in_the_background() -> Result<(), String> {
    let bench = Bench::new("todosleft");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Please note it")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.wait_for_gone("id:todos >> nth=1", GONE)?;
    say(&mut app, "Build it in the background and keep it")?;
    app.wait_for("id:in-background")?;
    app.wait_for("id:todos >> nth=1")?;
    app.wait_for("label:/^To-dos, 0 of 1 done/ >> nth=1")?;
    app.press("id:in-background")?;
    app.press("id:dialog >> label:/^Stop: Build the app$/")?;
    app.wait_for("id:dialog >> text:/^Stopped/")?;
    app.press("id:dialog >> label:Close")?;
    app.wait_for_gone("id:in-background", GONE)?;
    app.wait_for_gone("id:todos >> nth=1", GONE)?;
    assert_eq!(app.screen().count("id:todos")?, 1, "once nothing runs, the list stays in its turn only");
    Ok(())
}
