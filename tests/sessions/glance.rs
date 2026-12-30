use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Instant,
};

use nsh_core::{
    MountItem,
    animation::{AnimValues, Animator},
};

use super::*;

const GLANCE: &str = "label:Overview of the sessions";
const CLOSE: &str = "label:Close Overview";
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
fn a_session_that_finishes_while_glanced_at_takes_its_tile_away() -> Result<(), String> {
    let bench = Bench::new("glance-done");
    let _host = bench.host(1500);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "A quick one")?;
    app.wait_for(WORKING)?;
    app.wait_for("id:files-button")?;
    app.press(GLANCE)?;
    app.wait_for(&tile("A quick one"))?;
    app.wait_for_gone(&tile("A quick one"), Duration::from_secs(10))?;
    app.wait_for("id:glance >> text:/^Nothing at work$/")?;
    assert_eq!(app.screen().count("id:glance >> text:/^Done$/")?, 0);
    Ok(())
}

/// The box of the agent beside a session, on the session's tile.
const BESIDE: &str = "id:glance >> id:glance-sidecar-antigravity";
const STAGE: &str = "id:stage-session-body";

/// A session that finished, with the agent asked beside it still at work, and its Stage closed.
fn asked_beside(bench: &Bench) -> Result<Headless, String> {
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/btw go slow")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/go slow/")?;
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for_gone(STAGE, GONE)?;
    Ok(app)
}

#[test]
fn an_agent_at_work_beside_a_session_shows_on_its_tile_and_opens_in_its_stage() -> Result<(), String> {
    let bench = Bench::new("glance-beside");
    let _host = bench.host_to_ask_beside();
    let mut app = asked_beside(&bench)?;
    app.press(GLANCE)?;
    app.wait_for(&tile("Look around"))?;
    app.wait_for("id:glance >> text:/^Done$/")?;
    app.wait_for(&format!("{BESIDE} >> text:/^Run sleep 600$/"))?;
    app.wait_for("text:/^1 working$/")?;
    assert_eq!(app.screen().count("id:glance >> label:/^Icebow|^Chat/")?, 1, "it has no tile of its own");

    // The session itself opens as it was left, with nothing beside it.
    app.press(&tile("Look around"))?;
    app.wait_for_gone(TILES, GONE)?;
    assert_eq!(app.screen().count(STAGE)?, 0);

    // The agent opens beside its session, which the pane showed already.
    app.press(GLANCE)?;
    app.press(BESIDE)?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(&format!("{STAGE} >> text:/go slow/"))?;
    app.wait_for("text:/^Looked\\./")?;

    // And from another session, with its own.
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for_gone(STAGE, GONE)?;
    app.press("label:New session")?;
    app.wait_for_gone("text:/^Looked\\./", GONE)?;
    app.press(GLANCE)?;
    app.press(BESIDE)?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(&format!("{STAGE} >> text:/go slow/"))?;
    app.wait_for("text:/^Looked\\./")?;
    Ok(())
}

#[test]
fn what_an_agent_beside_a_session_asks_is_on_its_box_and_only_the_box_waits() -> Result<(), String> {
    let bench = Bench::new("glance-beside-asks");
    let _host = bench.host_to_ask_beside();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/btw allow the icon tests")?;
    app.press("label:Send")?;
    app.wait_for("text:/^npm install lru-cache$/")?;
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for_gone(STAGE, GONE)?;
    app.press(GLANCE)?;
    app.wait_for(&format!("{BESIDE} >> text:/^npm install lru-cache$/"))?;
    app.wait_for("id:glance >> text:/^Done$/")?;
    app.wait_for("id:glance >> text:/^@antigravity needs you$/")?;
    app.wait_for("text:/^1 needs you$/")?;
    Ok(())
}

#[test]
fn tab_reaches_the_agent_beside_a_session_and_return_opens_it_in_the_stage() -> Result<(), String> {
    let bench = Bench::new("glance-beside-keys");
    let _host = bench.host_to_ask_beside();
    let mut app = asked_beside(&bench)?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(BESIDE)?;
    app.press_key("right")?;
    app.press_key("tab")?;
    app.press_key("enter")?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(&format!("{STAGE} >> text:/go slow/"))?;
    Ok(())
}

#[test]
fn as_glance_opens_the_keyboard_is_on_the_tile_that_shows_it() -> Result<(), String> {
    let bench = Bench::new("glance-opens-keys");
    let _host = bench.host_to_ask_beside();
    let mut app = asked_beside(&bench)?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(BESIDE)?;
    app.press_key("tab")?;
    app.press_key("enter")?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(&format!("{STAGE} >> text:/go slow/"))?;
    Ok(())
}

#[test]
fn the_tile_the_keyboard_is_on_keeps_it_as_one_before_it_goes() -> Result<(), String> {
    let bench = Bench::new("glance-keeps-keys");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    for asked in ["Go slow one", "Go slow two", "Go slow three", "Go slow four"] {
        app.press("label:New session")?;
        say(&mut app, asked)?;
        app.wait_for(&format!("id:inbox >> text:/^{asked}$/"))?;
    }
    app.press("label:New session")?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(&tile("Go slow one"))?;
    // Two to a row, the newest first: from four to three, which then takes the place of four.
    app.press_key("right")?;
    let stop = icebow_proto::Call::Stop { session: bench.session_id_by_title("Go slow four") };
    icebow_client::ask_once(&bench.home, stop)?;
    app.wait_for_gone(&tile("Go slow four"), Duration::from_secs(10))?;
    // Under three is one now, and beside it two.
    app.press_key("down")?;
    app.press_key("enter")?;
    app.wait_for_gone(TILES, GONE)?;
    // Its words in the list, in the bar and in the pane.
    app.wait_until("the oldest session to open", GONE, |screen| {
        screen.texts().iter().filter(|text| **text == "Go slow one").count() > 1
    })?;
    Ok(())
}

#[test]
fn the_line_has_the_keyboard_back_as_glance_closes() -> Result<(), String> {
    let bench = Bench::new("glance-line-keys");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Go slow")?;
    app.wait_for(WORKING)?;
    app.type_text(LINE, "ab")?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(TILES)?;
    app.settle();
    app.press_key("c")?;
    app.press_key("escape")?;
    app.wait_for_gone(TILES, GONE)?;
    app.settle();
    app.press_key("d")?;
    app.wait_for("text:/^abd$/")?;
    Ok(())
}

/// The Stage's own button to put the terminal away: there only while the terminal shows.
const HIDE_TERMINAL: &str = "label:Hide the terminal";

#[test]
fn the_terminal_button_leaves_glance_and_shows_the_terminal_even_one_open_under_it() -> Result<(), String> {
    let bench = Bench::new("glance-terminal");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Go slow")?;
    app.wait_for(WORKING)?;
    app.type_text(LINE, "ab")?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(&tile("Go slow"))?;
    app.press("id:terminal-button")?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for(HIDE_TERMINAL)?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    // The terminal has the keyboard, not the Line that had it before Glance.
    app.settle();
    type_keys(&mut app, "echo late\n")?;
    app.wait_for("text:/^late$/")?;
    app.wait_for("text:/^ab$/")?;

    // Open already, and out of sight under Glance: it shows again, by its button and its keys.
    for by_keys in [false, true] {
        app.press(GLANCE)?;
        app.wait_for(TILES)?;
        app.wait_for_gone(HIDE_TERMINAL, GONE)?;
        if by_keys {
            app.press_key("mod+j")?;
        } else {
            app.press("id:terminal-button")?;
        }
        app.wait_for_gone(TILES, GONE)?;
        app.wait_for(HIDE_TERMINAL)?;
    }

    // Opened from the Line, it still has the keyboard when it was open under Glance already.
    app.type_text(LINE, "c")?;
    app.press_key("mod+shift+\\")?;
    app.wait_for(TILES)?;
    app.press("id:terminal-button")?;
    app.wait_for_gone(TILES, GONE)?;
    app.settle();
    type_keys(&mut app, "echo later\n")?;
    app.wait_for("text:/^later$/")?;

    // Out of Glance, it puts the terminal away as before.
    app.press("id:terminal-button")?;
    app.wait_for_gone(HIDE_TERMINAL, GONE)?;
    Ok(())
}

#[test]
fn keys_leave_alone_what_is_open_out_of_sight_under_glance() -> Result<(), String> {
    let bench = Bench::new("glance-hidden-keys");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Go slow")?;
    app.wait_for(WORKING)?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    app.press(GLANCE)?;
    app.wait_for(TILES)?;
    app.press_key("mod+d")?;
    app.settle();
    app.press("id:terminal-button")?;
    app.wait_for(HIDE_TERMINAL)?;
    app.settle();
    assert_eq!(app.screen().count("id:terminal-pane-header-2")?, 0, "the terminal is not split unseen");

    // Escape closes Glance, not the Files open under it.
    app.press("id:files-button")?;
    app.wait_for("id:stage >> id:files-surface")?;
    app.press(GLANCE)?;
    app.wait_for(TILES)?;
    app.press_key("escape")?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for("id:stage >> id:files-surface")?;
    Ok(())
}

#[test]
fn the_files_button_leaves_glance_and_shows_files_open_under_it() -> Result<(), String> {
    let bench = Bench::new("glance-files");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Go slow")?;
    app.wait_for(WORKING)?;
    app.wait_for("id:files-button")?;
    for _ in 0..2 {
        app.press(GLANCE)?;
        app.wait_for(&tile("Go slow"))?;
        app.press("id:files-button")?;
        app.wait_for_gone(TILES, GONE)?;
        app.wait_for("id:stage >> id:files-surface")?;
    }
    Ok(())
}

#[test]
fn the_files_button_shows_the_changes_open_under_glance_as_they_were() -> Result<(), String> {
    let bench = Bench::new("glance-changes");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    say(&mut app, "Please note it")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("id:files-button")?;
    app.wait_for("id:stage >> label:Changes, 2")?;
    app.press("id:files-tab-changes")?;
    app.wait_for("id:stage >> id:changes-view")?;
    app.press(GLANCE)?;
    app.wait_for(TILES)?;
    app.press("id:files-button")?;
    app.wait_for_gone(TILES, GONE)?;
    app.settle();
    app.wait_for("id:stage >> id:changes-view")?;
    Ok(())
}

/// The views whose frames move with a layout animation from now on.
fn glides(app: &mut Headless) -> Arc<Mutex<Vec<u32>>> {
    let glided = Arc::new(Mutex::new(Vec::new()));
    let kept = glided.clone();
    app.observe(move |_, batch| {
        let mut gliding = false;
        for item in &batch.items {
            match item {
                MountItem::LayoutAnimation(animation) => gliding = animation.update.is_some(),
                MountItem::Frame { id, .. } if gliding => kept.lock().unwrap().push(*id),
                _ => {}
            }
        }
    });
    glided
}

/// Whether view `id`, or one it is in, moved with a layout animation: one of `glided`.
fn glided_with(screen: &nsh_testing::Screen, id: u32, glided: &[u32]) -> bool {
    let nodes = screen.layout_nodes();
    let parent = |id: u32| nodes.iter().find(|node| node.id == id).map(|node| node.parent);
    std::iter::successors(Some(id), |&id| parent(id).filter(|&up| up != nsh_core::ROOT_ID))
        .any(|id| glided.contains(&id))
}

#[test]
fn a_tile_whose_session_stops_goes_and_the_one_after_it_glides_into_its_place() -> Result<(), String> {
    let bench = Bench::new("glance-stopped");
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
    // The newest first: w2, "Read it slowly", then w1.
    let first = corner_of_tile(app.screen(), "Read it slowly");
    assert!(first.is_some() && first < corner_of_tile(app.screen(), "Make a plan and go slow"));
    let glided = glides(&mut app);
    let s2 = bench.session_id_by_title("Read it slowly");
    let stop = icebow_proto::Call::Stop { session: s2 };
    icebow_client::ask_once(&bench.home, stop)?;
    app.wait_for_gone(&tile("Read it slowly"), Duration::from_secs(10))?;
    app.wait_until("the tile left to take the first place", GONE, |screen| {
        corner_of_tile(screen, "Make a plan and go slow") == first
    })?;
    let left = app.screen().id(&tile("Make a plan and go slow"))?;
    assert!(glided_with(app.screen(), left, &glided.lock().unwrap()), "it glides there");
    assert_eq!(app.screen().count("id:inbox >> text:/^Read it slowly$/")?, 1, "the stopped session stays listed");
    Ok(())
}

/// How far down the tile of `title` starts, in Glance.
fn top_of_tile(screen: &nsh_testing::Screen, title: &str) -> Option<f32> {
    corner_of_tile(screen, title).map(|(top, _)| top)
}

/// Where the tile of `title` starts in Glance: how far down, then how far along.
fn corner_of_tile(screen: &nsh_testing::Screen, title: &str) -> Option<(f32, f32)> {
    let origin = screen.layout(&tile(title)).ok()??.bounds.origin;
    Some((origin.y.0, origin.x.0))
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

/// Follows the app's native animations to inspect a view's settled motion values.
struct Motions {
    animator: Animator,
    bound: HashSet<u32>,
    epoch: Instant,
}

impl Motions {
    fn watch(app: &mut Headless) -> Arc<Mutex<Self>> {
        let state =
            Arc::new(Mutex::new(Self { animator: Animator::default(), bound: HashSet::new(), epoch: Instant::now() }));
        let kept = state.clone();
        app.observe(move |_, batch| {
            let mut state = kept.lock().unwrap();
            let now = state.epoch.elapsed().as_secs_f64();
            for item in &batch.items {
                if let MountItem::AnimationBindings { id, bindings } = item {
                    if bindings.is_empty() {
                        state.bound.remove(id);
                    } else {
                        state.bound.insert(*id);
                    }
                }
                state.animator.apply(item);
            }
            state.animator.tick(now);
        });
        state
    }

    fn settled(&mut self, id: u32) -> Option<AnimValues> {
        let now = self.epoch.elapsed().as_secs_f64();
        let mut copy = self.animator.clone();
        copy.tick(now);
        copy.tick(now + 2.0);
        let mut found = None;
        copy.write(|view| (view == id).then_some(view), |_, values, _| found = Some(values));
        found
    }

    fn pane_of(&self, screen: &nsh_testing::Screen, leaf: u32) -> Option<u32> {
        let nodes = screen.layout_nodes();
        let parent = |id: u32| nodes.iter().find(|node| node.id == id).map(|node| node.parent);
        std::iter::successors(Some(leaf), |&id| parent(id).filter(|&up| up != nsh_core::ROOT_ID))
            .find(|id| self.bound.contains(id))
    }
}

#[test]
fn opening_a_done_session_from_glance_returns_the_pane_to_rest() -> Result<(), String> {
    let bench = Bench::new("glance-done-open");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    let motions = Motions::watch(&mut app);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("id:inbox >> text:/^Done$/")?;
    app.press("label:New session")?;
    say(&mut app, "Read it slowly")?;
    app.wait_for("id:inbox >> text:/^Read it slowly$/")?;
    let pane = motions
        .lock()
        .unwrap()
        .pane_of(app.screen(), app.screen().id("id:feed")?)
        .ok_or("the pane is bound to Glance's motion")?;
    app.press(GLANCE)?;
    app.wait_for(&tile("Read it slowly"))?;
    // Opening Glance from a working session shrinks the pane into its tile (off-center).
    let shrunk = motions.lock().unwrap().settled(pane).ok_or("pane motion values")?;
    assert!(
        shrunk.transform[0].unwrap_or(0.0).abs() > 1.0 || shrunk.transform[1].unwrap_or(0.0).abs() > 1.0,
        "shrinking into the tile translates the pane, got {:?}",
        shrunk.transform
    );
    // Opening a done session (which has no tile in Glance) must return the pane to rest, not leave
    // the tile's translation behind.
    app.press("id:inbox >> text:/^Tidy the notes$/")?;
    app.wait_for_gone(TILES, GONE)?;
    let at_rest = |values: AnimValues| {
        assert_eq!(values.opacity, Some(1.0), "pane opacity returns to 1");
        assert_eq!(values.transform[0], Some(0.0), "translateX resets to 0");
        assert_eq!(values.transform[1], Some(0.0), "translateY resets to 0");
        assert_eq!(values.transform[5], Some(1.0), "scaleX returns to 1");
        assert_eq!(values.transform[6], Some(1.0), "scaleY returns to 1");
    };
    at_rest(motions.lock().unwrap().settled(pane).ok_or("pane motion values")?);
    // Starting a new session from Glance (also with no tile) likewise returns the pane to rest.
    app.press("id:inbox >> text:/^Read it slowly$/")?;
    app.press(GLANCE)?;
    app.wait_for(&tile("Read it slowly"))?;
    app.press("label:New session")?;
    app.wait_for_gone(TILES, GONE)?;
    app.wait_for("Say what you want")?;
    at_rest(motions.lock().unwrap().settled(pane).ok_or("pane motion values")?);
    Ok(())
}
