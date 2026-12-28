//! What a session's agent asks besides leave to do something: its plan, read whole on a page of
//! its own and approved or sent back with what the person says, and its questions, answered by
//! picking or in the person's own words.

use super::*;

/// A session set to plan only, whose agent is then asked `words` and puts a plan to the person.
fn planned(app: &mut Headless, words: &str) -> Result<(), String> {
    say(app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.press(AGENT)?;
    app.wait_for("id:agent-picker")?;
    app.wait_for("label:Mode: Ask first")?;
    app.press("label:Plan only")?;
    app.wait_for("label:Mode: Plan only")?;
    app.press_key("Escape")?;
    say(app, words)?;
    app.wait_for("text:It has a plan for you to approve.")
}

/// A session whose agent asks to carry out its plan, as Claude asks.
fn proposed(app: &mut Headless) -> Result<(), String> {
    planned(app, "Please propose how to fix the tides")
}

#[test]
fn a_plan_its_agent_asks_about_only_in_words_gets_the_same_card_and_a_yes_goes_on_in_auto_mode() -> Result<(), String> {
    let bench = Bench::new("plan-in-words");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    planned(&mut app, "Please plan it in words")?;
    app.wait_for("text:/please approve it and I.ll proceed/")?;
    app.wait_for("label:Read the whole plan: Chart Staithes")?;
    app.press("text:/^Yes, and use auto mode$/")?;
    app.wait_for("text:/You said: Approved\\. Go ahead with the plan\\./")?;
    app.wait_for("text:/Set to: model default, mode auto\\.$/")?;
    app.press(AGENT)?;
    app.wait_for("label:Mode: Auto")?;
    Ok(())
}

const READ_PLAN: &str = "label:Read the whole plan: Fix the Tuesday times";

#[test]
fn a_plan_is_read_whole_on_its_page_and_approved_in_auto_mode_which_the_session_keeps() -> Result<(), String> {
    let bench = Bench::new("plan-approved");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    proposed(&mut app)?;
    app.wait_for("text:/^Or say below what to change in it/")?;
    app.press(READ_PLAN)?;
    app.wait_for("id:stage >> id:plan-review")?;
    app.wait_for("text:/Proposed in turn 2\\./")?;
    app.press("id:stage >> text:/^Yes, and use auto mode$/")?;
    app.wait_for_gone("id:plan-review", GONE)?;
    app.wait_for("text:/^Building\\. In mode auto from here on\\.$/")?;
    app.press(AGENT)?;
    app.wait_for("label:Mode: Auto")?;
    app.press_key("Escape")?;
    app.press(READ_PLAN)?;
    app.wait_for("id:stage >> id:plan-review")?;
    app.wait_for("text:/Proposed in turn 2\\./")?;
    assert_eq!(app.screen().count("label:What to change in the plan")?, 0, "a plan kept from before is to read");
    app.press("id:stage >> label:Copy")?;
    app.wait_for("id:stage >> label:Copied")?;
    app.press("id:stage >> label:Close plan")?;
    app.wait_for_gone("id:plan-review", GONE)?;
    app.wait_for(READ_PLAN)
}

#[test]
fn what_is_said_about_a_plan_on_its_page_sends_it_back_to_planning_with_those_words() -> Result<(), String> {
    let bench = Bench::new("plan-revised");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    proposed(&mut app)?;
    app.press(READ_PLAN)?;
    app.wait_for("id:stage >> id:plan-review")?;
    assert_eq!(app.screen().count("id:stage >> text:/^Revise the plan$/")?, 0, "nothing said yet");
    assert_eq!(
        app.screen().count("label:What to change in the plan")?,
        0,
        "docked plan shares the visible Line instead of duplicating the input"
    );
    app.press("id:stage >> label:Fill the window")?;
    app.wait_for("label:What to change in the plan")?;
    app.type_text("label:What to change in the plan", "Keep Monday as it is")?;
    app.press("id:stage >> text:/^Revise the plan$/")?;
    app.wait_for_gone("id:plan-review", GONE)?;
    app.wait_for("text:/You said: Keep Monday as it is/")?;
    assert_eq!(app.screen().count("text:It has a plan for you to approve.")?, 0);
    Ok(())
}

#[test]
fn a_session_named_in_what_is_said_about_a_plan_goes_with_it() -> Result<(), String> {
    let bench = Bench::new("plan-revised-naming");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Chart the tides for Whitby")?;
    app.wait_for("text:/^Looked\\./")?;
    let charted = bench.session_id(1);
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    proposed(&mut app)?;
    app.press(READ_PLAN)?;
    app.wait_for("id:stage >> id:plan-review")?;
    app.press("id:stage >> label:Fill the window")?;
    app.wait_for("label:What to change in the plan")?;
    app.type_text("label:What to change in the plan", &format!("Do it as {} did", charted.0))?;
    app.press("id:stage >> text:/^Revise the plan$/")?;
    app.wait_for_gone("id:plan-review", GONE)?;
    app.wait_for("text:/The person points at another piece of their work in Icebow/")
}

#[test]
fn the_agents_questions_are_answered_on_their_card_by_picking_and_in_ones_own_words() -> Result<(), String> {
    let bench = Bench::new("questions");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Please ask me where the tides go")?;
    app.wait_for("id:questions")?;
    app.wait_for("text:Which database should hold the tide tables?")?;
    app.wait_for("text:/^Postgres \\(Recommended\\)$/")?;
    app.wait_for("id:question-pager >> text:1/2")?;
    app.wait_for("text:/^Next$/")?;
    assert_eq!(app.screen().count("text:/^Answer$/")?, 0, "non-last page offers Next, not Answer");
    app.press("label:Postgres (Recommended)")?;
    app.wait_for("label:Postgres (Recommended), picked")?;
    app.wait_for("id:question-pager >> text:1/2")?;
    app.press("text:/^Next$/")?;
    app.wait_for("id:question-pager >> text:2/2")?;
    app.wait_for("text:/^Answer$/")?;
    assert_eq!(app.screen().count("label:Skip this question")?, 0, "the last question has no Skip");
    app.press("label:Previous question")?;
    app.wait_for("label:Postgres (Recommended), picked")?;
    app.press("label:Skip this question")?;
    app.wait_for("id:question-pager >> text:2/2")?;
    app.press("label:Previous question")?;
    app.wait_for("label:Postgres (Recommended)")?;
    assert_eq!(app.screen().count("label:Postgres (Recommended), picked")?, 0, "a skipped question is unanswered");
    app.press("label:SQLite")?;
    app.wait_for("label:SQLite, picked")?;
    app.wait_for("id:question-pager >> text:1/2")?;
    app.type_text("label:Your own answer to Database", "for now")?;
    app.wait_for("id:question-pager >> text:1/2")?;
    app.press("text:/^Next$/")?;
    app.wait_for("id:question-pager >> text:2/2")?;
    app.press("label:Whitby")?;
    app.press("label:Robin Hood's Bay")?;
    app.wait_for("id:question-pager >> text:2/2")?;
    app.press("label:Previous question")?;
    app.wait_for("label:SQLite, picked")?;
    app.press("text:/^Next$/")?;
    app.wait_for("id:question-pager >> text:2/2")?;
    app.press("text:/^Answer$/")?;
    app.wait_for_gone("id:questions", GONE)?;
    app.wait_for("text:/^Answered\\./")?;
    Ok(())
}
