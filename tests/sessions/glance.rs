use super::*;

const GLANCE: &str = "label:Glance at the sessions";
const CLOSE: &str = "label:Close Glance";
const TILES: &str = "id:glance";
const PLANNED: &str = "label:/^To-dos, 2 of 3 done/";

fn tile(title: &str) -> String {
    format!("id:glance >> text:/^{title}$/")
}

#[test]
fn glance_shows_each_session_at_work_as_a_tile_that_opens_it() -> Result<(), String> {
    let bench = Bench::new("glance");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Make a plan and go slow")?;
    app.wait_for(PLANNED)?;
    app.press("label:New session")?;
    say(&mut app, "Read it slowly")?;
    app.wait_for("id:inbox >> text:/^Read it slowly$/")?;
    app.press(GLANCE)?;
    app.wait_for(&tile("Make a plan and go slow"))?;
    app.wait_for(&tile("Read it slowly"))?;
    app.wait_for("id:glance >> text:/^2 of 3$/")?;
    app.wait_for("id:glance >> text:/^Run sleep 600$/ >> nth=1")?;
    app.press(&tile("Make a plan and go slow"))?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(PLANNED)?;
    Ok(())
}

#[test]
fn the_arrow_keys_move_among_the_tiles_and_return_opens_the_one_reached() -> Result<(), String> {
    let bench = Bench::new("glance-keys");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Make a plan and go slow")?;
    app.wait_for(PLANNED)?;
    app.press("label:New session")?;
    say(&mut app, "Read it slowly")?;
    app.wait_for("id:inbox >> text:/^Read it slowly$/")?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(&tile("Make a plan and go slow"))?;
    // The first arrow reaches the tile of the session the pane showed, the newest; the next one
    // the tile after it.
    app.press_key("right")?;
    app.press_key("right")?;
    app.press_key("enter")?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(PLANNED)?;
    Ok(())
}

#[test]
fn glance_goes_back_to_what_it_covered_by_its_button_escape_back_or_its_keys() -> Result<(), String> {
    let bench = Bench::new("glance-back");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Make a plan and go slow")?;
    app.wait_for(PLANNED)?;
    app.press(GLANCE)?;
    app.wait_for(&tile("Make a plan and go slow"))?;
    app.press(CLOSE)?;
    app.wait_for_gone(TILES, GONE)?;
    for leave in ["escape", "mod+[", "mod+shift+\\"] {
        app.press_key("mod+shift+\\")?;
        app.wait_for(TILES)?;
        app.press_key(leave)?;
        app.wait_for_gone(TILES, GONE)?;
    }
    app.wait_for(PLANNED)?;
    Ok(())
}

#[test]
fn a_session_that_finishes_while_glanced_at_keeps_its_tile_as_done() -> Result<(), String> {
    let bench = Bench::new("glance-done");
    let _host = bench.host(1500);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "A quick one")?;
    app.wait_for(WORKING)?;
    app.press(GLANCE)?;
    app.wait_for(&tile("A quick one"))?;
    app.wait_until("its tile to say it is done", Duration::from_secs(10), |screen| {
        screen.count("id:glance >> text:/^Done$/").is_ok_and(|done| done == 1)
    })?;
    assert_eq!(app.screen().count(&tile("A quick one"))?, 1, "it keeps its place");
    Ok(())
}

#[test]
fn glance_is_offered_only_where_the_list_has_room_beside_the_pane() -> Result<(), String> {
    let bench = Bench::new("glance-column");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    assert_eq!(app.screen().count(GLANCE)?, 0);
    Ok(())
}

/// How far down the tile of `title` starts, in Glance.
fn top_of_tile(screen: &nsh_testing::Screen, title: &str) -> Option<f32> {
    Some(screen.layout(&tile(title)).ok()??.bounds.origin.y.0)
}

#[test]
fn hiding_the_list_while_glancing_lays_the_tiles_out_again_across_the_room_it_leaves() -> Result<(), String> {
    const ASKED: [&str; 3] = ["Go slow one", "Go slow two", "Go slow three"];
    let bench = Bench::new("glance-side");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    for (at, asked) in ASKED.into_iter().enumerate() {
        if at > 0 {
            app.press("label:New session")?;
        }
        say(&mut app, asked)?;
        app.wait_for(&format!("id:inbox >> text:/^{asked}$/"))?;
    }
    app.press(GLANCE)?;
    for asked in ASKED {
        app.wait_for(&tile(asked))?;
    }
    // Beside the list, two tiles fit in a row, the newest first: the oldest starts the next row.
    let rows = |screen: &nsh_testing::Screen| ASKED.map(|asked| top_of_tile(screen, asked));
    let [one, two, three] = rows(app.screen());
    assert_eq!(two, three, "the two newest share the first row");
    assert!(one > two, "the oldest starts the second");
    app.press("label:Hide the list of sessions")?;
    app.wait_until("the tiles to share one row in the room the list left", GONE, |screen| {
        let [one, two, three] = rows(screen);
        one.is_some() && one == two && two == three
    })?;
    assert_eq!(app.screen().count(TILES)?, 1, "Glance stays");
    Ok(())
}
