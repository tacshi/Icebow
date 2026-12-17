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
    assert_eq!(described, "Say what you want. Type @ to mention or / for commands");
    for id in ["toggle-sessions", "go-back", "go-forward", "new-session", "open-settings"] {
        assert_eq!(app.screen().count(&format!("id:{id}"))?, 1, "one button known as {id}");
    }
    assert_eq!(read(&app, "id:inbox")?.0, "Sessions");

    say(&mut app, "Look around, call it Tide tables")?;
    app.wait_for("text:/^Looked\\./")?;
    let s1 = bench.session_id(1);
    let s1_row = format!("id:session-{}", s1.0);
    assert_eq!(read(&app, "id:feed")?.0, "Conversation");
    app.press("id:new-session")?;
    say(&mut app, "Look around, call it Moon phases")?;
    let s2 = bench.session_id_by_title("Moon phases");
    let s2_row = format!("id:session-{}", s2.0);
    let done = |screen: &nsh_testing::Screen| {
        let named = |id: &str| screen.accessibility(Some(id)).ok().flatten().and_then(|node| node.label);
        named(&s1_row).is_some_and(|name| name.ends_with(", Done"))
            && named(&s2_row).is_some_and(|name| name.ends_with(", Done"))
    };
    app.wait_until("both sessions done", Duration::from_secs(10), done)?;
    assert_eq!(read(&app, &s1_row)?, (format!("Tide tables, Chat {}, Done", s1.0), false));
    assert_eq!(read(&app, &s2_row)?, (format!("Moon phases, Chat {}, Done", s2.0), true));

    app.press(&s1_row)?;
    app.wait_until("the first session open", GONE, |screen| screen.selected(&s1_row).unwrap_or(false))?;
    assert!(!app.screen().selected(&s2_row)?, "only the open session's row is selected");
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
    let s1 = bench.session_id(1);
    let s1_row = format!("id:session-{}", s1.0);
    assert!(app.screen().selected(&s1_row)?);
    app.press(&s1_row)?;
    app.wait_for(FOLDED)?;
    assert!(app.screen().selected(&s1_row)?, "clicking the open session keeps it selected");
    assert_eq!(
        app.screen().count("text:/^\u{200b}?Say what you want/")?,
        0,
        "clicking the open session stays in its detail view"
    );
    app.press_key("mod+n")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    assert!(!app.screen().selected(&s1_row)?);
    app.press(&s1_row)?;
    app.wait_for(FOLDED)?;
    assert!(app.screen().selected(&s1_row)?);
    Ok(())
}
