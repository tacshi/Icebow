//! What assistive tools and UI tests find on a Mac: the list of sessions and the conversation by
//! name, each session's row by an id of its own under a short name, the open one selected, the
//! bar's buttons by their ids, and the Line's field by its name and id, which its placeholder
//! describes.

use super::*;

/// What screen readers call the view `selector` names, and whether it is selected.
fn read(app: &Headless, selector: &str) -> Result<(String, bool), String> {
    let node = app.screen().accessibility(Some(selector))?.ok_or_else(|| format!("no {selector}"))?;
    Ok((node.label.unwrap_or_default(), node.selected))
}

#[test]
fn on_a_mac_assistive_tools_find_the_sessions_the_conversation_the_bar_and_the_line() -> Result<(), String> {
    let bench = Bench::new("accessible");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    let line = app.screen().accessibility(Some("id:line"))?.ok_or("the Line's field has an id")?;
    assert_eq!(line.label.as_deref(), Some("Say what you want"));
    let described = line.description.unwrap_or_default();
    assert!(described.starts_with("Say what you want. @ another session"), "described as: {described}");
    for id in ["toggle-sessions", "go-back", "go-forward", "new-session", "open-settings", "open-github"] {
        assert_eq!(app.screen().count(&format!("id:{id}"))?, 1, "one button known as {id}");
    }
    assert_eq!(read(&app, "id:inbox")?.0, "Sessions");

    say(&mut app, "Look around, call it Tide tables")?;
    app.wait_for("text:/^Looked\\./")?;
    assert_eq!(read(&app, "id:feed")?.0, "Conversation");
    app.press("id:new-session")?;
    say(&mut app, "Look around, call it Moon phases")?;
    let done = |screen: &nsh_testing::Screen| {
        let named = |id: &str| screen.accessibility(Some(id)).ok().flatten().and_then(|node| node.label);
        named("id:session-w1").is_some_and(|name| name.ends_with(", Done"))
            && named("id:session-w2").is_some_and(|name| name.ends_with(", Done"))
    };
    app.wait_until("both sessions done", Duration::from_secs(10), done)?;
    assert_eq!(read(&app, "id:session-w1")?, ("Tide tables, No folder w1, Done".to_owned(), false));
    assert_eq!(read(&app, "id:session-w2")?, ("Moon phases, No folder w2, Done".to_owned(), true));

    app.press("id:session-w1")?;
    app.wait_until("the first session open", GONE, |screen| screen.selected("id:session-w1").unwrap_or(false))?;
    assert!(!app.screen().selected("id:session-w2")?, "only the open session's row is selected");
    Ok(())
}

#[test]
fn clicking_the_open_session_keeps_it_open_and_mod_n_starts_a_new_one() -> Result<(), String> {
    let bench = Bench::new("keep-open");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    assert!(app.screen().selected("id:session-w1")?);
    app.press("id:session-w1")?;
    app.wait_for(FOLDED)?;
    assert!(app.screen().selected("id:session-w1")?, "clicking the open session keeps it selected");
    assert_eq!(
        app.screen().count("text:/^\u{200b}?Say what you want/")?,
        0,
        "clicking the open session stays in its detail view"
    );
    app.press_key("mod+n")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    assert!(!app.screen().selected("id:session-w1")?);
    app.press("id:session-w1")?;
    app.wait_for(FOLDED)?;
    assert!(app.screen().selected("id:session-w1")?);
    Ok(())
}
