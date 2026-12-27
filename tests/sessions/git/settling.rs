use crate::*;

const TIDY: &str = "id:inbox >> text:/^Tidy the notes$/";

/// Has "Tidy the notes" done and listed so. Its last words are heard before its row moves from Working
/// to Done, and a menu opened on the row in between goes away with it.
fn tidied(app: &mut Headless) -> Result<(), String> {
    say(app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    app.wait_for("id:inbox >> text:/^Done$/")
}

#[test]
fn a_done_session_is_settled_or_put_away_from_its_menu_and_brought_back_to_done() -> Result<(), String> {
    let bench = Bench::new("menu");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    tidied(&mut app)?;
    app.right_click(TIDY)?;
    app.wait_for("text:/^Archive$/")?;
    app.press("text:/^Settle$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    app.right_click(TIDY)?;
    app.press("text:/^Archive$/")?;
    app.wait_for_gone(TIDY, GONE)?;
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0);
    assert_eq!(app.screen().count("label:/^Archived: /")?, 0, "Archived is not shown in the sidebar");
    app.press("label:Settings")?;
    app.wait_for("label:Close Settings")?;
    app.press("id:settings >> text:/^Sessions$/")?;
    app.wait_for("id:settings-body >> text:/^Tidy the notes$/")?;
    app.press("label:Bring back Tidy the notes")?;
    app.wait_for("id:settings-body >> text:/No archived sessions/")?;
    app.press("label:Close Settings")?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    app.wait_for("id:inbox >> text:/^Done$/")?;
    app.wait_for(TIDY)?;
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0, "brought back, it is done, not settled");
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
    tidied(&mut app)?;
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
    shows(&mut app, 0.78, "a settled session to fade")?;
    app.hover(TIDY)?;
    shows(&mut app, 1.0, "a settled session pointed at to show in full")?;
    app.press(TIDY)?;
    app.hover("label:Settled: 1, shown")?;
    shows(&mut app, 1.0, "the open session to show in full")
}

#[test]
fn on_a_phone_swiping_rows_settles_mutes_archives_and_swiping_a_message_quotes_it() -> Result<(), String> {
    let bench = Bench::new("touch-row-quote-swipes");
    let _host = bench.host_with_agent();
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    say(&mut phone, "Look around")?;
    phone.wait_for("text:/^Looked\\./")?;

    // 1. Swipe right across the assistant's reply quotes it into the Line.
    phone.wait_for("id:swipe-quote-answer")?;
    phone.drag(
        "id:swipe-quote-answer",
        nsh_engine::Point::new(Points(120.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for("text:/Ask about this/")?;
    phone.wait_for("text:/\u{201c}.*Looked\\./")?;

    // Return to the sessions list on the phone stack.
    let s1 = bench.session_id(1);
    let row = format!("id:session-{}", s1.0);
    let swipe_mute = format!("id:session-{}-swipe-mute", s1.0);
    let swipe_archive = format!("id:session-{}-swipe-archive", s1.0);
    phone.back()?;
    phone.wait_for(&row)?;

    // 2. Swipe left on the session row reveals Mute and Archive; tapping Mute toggles mute.
    phone.drag(&row, nsh_engine::Point::new(Points(-140.0), Points(0.0)), nsh_testing::DragOptions::default())?;
    phone.wait_for(&swipe_mute)?;
    phone.wait_for(&swipe_archive)?;
    phone.press(&swipe_mute)?;
    phone.wait_for("label:/muted/")?;
    phone.wait_for_gone(&swipe_mute, GONE)?;

    // 3. Swipe right on the Done session row settles it directly.
    phone.drag(&row, nsh_engine::Point::new(Points(140.0), Points(0.0)), nsh_testing::DragOptions::default())?;
    phone.wait_for("label:Settled: 1, folded")?;

    // 4. Unfold Settled, swipe left, and Archive it.
    phone.press("label:Settled: 1, folded")?;
    phone.wait_for(&row)?;
    phone.drag(&row, nsh_engine::Point::new(Points(-140.0), Points(0.0)), nsh_testing::DragOptions::default())?;
    phone.wait_for(&swipe_archive)?;
    phone.press(&swipe_archive)?;
    phone.wait_for_gone(&row, GONE)?;
    Ok(())
}

#[test]
fn a_pinned_session_sits_above_working_and_does_not_fade_when_settled() -> Result<(), String> {
    let bench = Bench::new("pin");
    let _host = bench.host(600);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    tidied(&mut app)?;
    app.right_click(TIDY)?;
    app.wait_for("text:/^Pin$/")?;
    app.press("text:/^Pin$/")?;
    app.wait_for("id:inbox >> text:/^Pinned$/")?;
    assert_eq!(app.screen().count("id:inbox >> text:/^Done$/")?, 0);
    // Settling a pinned session keeps it in Pinned at full opacity even when not open.
    app.right_click(TIDY)?;
    app.press("text:/^Settle$/")?;
    app.press("label:New session")?;
    app.wait_for("id:inbox >> text:/^Pinned$/")?;
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0);
    shows(&mut app, 1.0, "a settled pinned session stays at full opacity")?;
    // Start a second session that runs; Pinned must sit above Working.
    say(&mut app, "Long running task")?;
    app.wait_for("id:inbox >> text:/^Working$/")?;
    let pinned_y =
        app.screen().layout("id:inbox >> text:/^Pinned$/")?.ok_or("Pinned header missing")?.bounds.origin.y.0;
    let working_y =
        app.screen().layout("id:inbox >> text:/^Working$/")?.ok_or("Working header missing")?.bounds.origin.y.0;
    assert!(pinned_y < working_y, "Pinned header (y={pinned_y}) must sit above Working header (y={working_y})");
    let s1 = bench.session_id_by_title("Tidy the notes");
    let s1_row = format!("id:session-{}", s1.0);
    let a11y = app.screen().accessibility(Some(&s1_row))?.ok_or("pinned session row missing")?;
    assert!(
        a11y.label.as_deref().is_some_and(|label| label.contains("pinned")),
        "pinned row accessibility label should mention pinned, got {:?}",
        a11y.label
    );
    // Unpinning returns the settled session to the Settled fold.
    app.right_click(TIDY)?;
    app.wait_for("text:/^Unpin$/")?;
    app.press("text:/^Unpin$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("id:inbox >> text:/^Pinned$/")?, 0);
    Ok(())
}
