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
fn a_session_that_finishes_while_glanced_at_takes_its_tile_away() -> Result<(), String> {
    let bench = Bench::new("glance-done");
    let _host = bench.host(1500);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "A quick one")?;
    app.wait_for(WORKING)?;
    app.press(GLANCE)?;
    app.wait_for(&tile("A quick one"))?;
    app.wait_for_gone(&tile("A quick one"), Duration::from_secs(10))?;
    app.wait_for("id:glance >> text:/^Nothing at work$/")?;
    assert_eq!(app.screen().count("id:glance >> text:/^Done$/")?, 0);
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
    let stop = gannet_proto::Call::Stop { session: gannet_proto::SessionId("w2".into()) };
    gannet_client::ask_once(&bench.home, stop)?;
    app.wait_for_gone(&tile("Read it slowly"), Duration::from_secs(10))?;
    app.wait_until("the tile left to take the first place", GONE, |screen| {
        corner_of_tile(screen, "Make a plan and go slow") == first
    })?;
    let left = app.screen().id(&tile("Make a plan and go slow"))?;
    assert!(glided_with(app.screen(), left, &glided.lock().unwrap()), "it glides there");
    assert_eq!(app.screen().count("id:inbox >> text:/^Read it slowly$/")?, 1, "the stopped session stays listed");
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
