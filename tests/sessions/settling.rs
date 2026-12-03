use super::*;

const TIDY: &str = "id:inbox >> text:/^Tidy the notes$/";

#[test]
fn a_done_session_is_settled_or_put_away_from_its_menu_and_brought_back() -> Result<(), String> {
    let bench = Bench::new("menu");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    app.right_click(TIDY)?;
    app.wait_for("text:/^Archive$/")?;
    app.press("text:/^Settle$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    app.right_click(TIDY)?;
    app.press("text:/^Archive$/")?;
    app.wait_for("label:Archived: 1, folded")?;
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0);
    app.right_click(TIDY)?;
    app.press("text:/^Bring back$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("label:/^Archived: /")?, 0);
    Ok(())
}

#[test]
fn a_done_session_is_settled_by_the_button_its_row_shows_when_pointed_at() -> Result<(), String> {
    let bench = Bench::new("settle-hover");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    app.wait_for(SETTLE)?;
    assert_eq!(app.screen().count(SETTLE)?, 1, "only the done session offers it");
    app.press(SETTLE)?;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0, "unseen, it takes no touch");
    app.hover(TIDY)?;
    app.press(SETTLE)?;
    app.wait_for("label:Settled: 1, folded")?;
    app.press("label:Settled: 1, folded")?;
    app.wait_for(TIDY)?;
    assert_eq!(app.screen().count(SETTLE)?, 0, "a settled session has nothing left to settle");
    Ok(())
}

/// Waits for the row of "Tidy the notes" to show at `opacity`.
fn shows(app: &mut Headless, opacity: f32, what: &str) -> Result<(), String> {
    app.wait_until(what, GONE, |screen| {
        screen.view_style(TIDY).ok().flatten().is_some_and(|style| (style.effective_opacity - opacity).abs() < 0.01)
    })
}

#[test]
fn a_settled_session_fades_until_pointed_at_or_opened() -> Result<(), String> {
    let bench = Bench::new("settled-fades");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    app.press(TIDY)?;
    app.wait_for(LINE)?;
    app.hover(LINE)?;
    shows(&mut app, 1.0, "a done session to stand out")?;
    app.right_click(TIDY)?;
    app.press("text:/^Settle$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    app.press("label:New session")?;
    app.press("label:Settled: 1, folded")?;
    app.wait_for(TIDY)?;
    shows(&mut app, 0.5, "a settled session to fade")?;
    app.hover(TIDY)?;
    shows(&mut app, 1.0, "a settled session pointed at to show in full")?;
    app.press(TIDY)?;
    app.hover("label:Settled: 1, shown")?;
    shows(&mut app, 1.0, "the open session to show in full")
}
