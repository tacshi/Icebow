use crate::*;

#[test]
fn on_a_computer_the_line_takes_the_keyboard_when_exit_or_hide_puts_the_terminal_away() -> Result<(), String> {
    let bench = Bench::new("exit");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    let (shells, a_while) = ("label:/^Terminal($| \u{00b7} )/", GONE * 10);
    app.press("id:terminal-button")?;
    app.wait_until("a shell", a_while, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert_eq!(app.screen().count(shells)?, 2, "the button and its shell");
    app.press_keys(&["e", "x", "i", "t", "enter"])?;
    app.wait_until("the shell to go", a_while, |screen| screen.count(shells).unwrap_or(0) == 1)?;
    app.press_keys(&["o", "k"])?;
    app.wait_for("text:/^ok$/")?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", a_while, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    app.press("label:Hide the terminal")?;
    app.press_keys(&["n", "o", "w"])?;
    app.wait_for("text:/^oknow$/")?;
    Ok(())
}

#[test]
fn on_a_tablet_and_a_phone_the_terminal_sits_in_the_bar_and_hangs_below_it() -> Result<(), String> {
    let bench = Bench::new("tablet-terminal");
    let _host = bench.host(5);
    let mut tablet = bench.app(PANES);
    tablet.wait_for("Nothing here yet")?;
    assert!(top_of(&tablet, "id:terminal-button")? < top_of(&tablet, LINE)?, "the tool is in the bar, not the Line");
    tablet.press("id:terminal-button")?;
    tablet.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    let tool = tablet.screen().layout("id:terminal-button")?.ok_or("the tool is not laid out")?;
    let bar_ends = tool.bounds.origin.y.0 + tool.bounds.size.height.0;
    assert!(top_of(&tablet, "id:terminal")? >= bar_ends, "the terminal hangs below the bar");
    tablet.press("id:terminal-button")?;
    tablet.wait_for_gone("id:terminal", GONE)?;
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    assert_eq!(phone.screen().count("id:terminal-button")?, 0, "a phone keeps the Line clear of tool buttons");
    assert!(top_of(&phone, "id:computer-tools")? < top_of(&phone, LINE)?, "computer tools sit in the bar");
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    let menu = phone.screen().layout("id:computer-tools")?.ok_or("the menu button is not laid out")?;
    let phone_bar_ends = menu.bounds.origin.y.0 + menu.bounds.size.height.0;
    assert!(top_of(&phone, "id:terminal")? >= phone_bar_ends, "the phone's terminal hangs below the bar");
    Ok(())
}

#[test]
fn on_a_phone_the_terminal_always_fills_the_screen_over_the_line_and_a_wider_screen_offers_it() -> Result<(), String> {
    let bench = Bench::new("phone-terminal");
    let _host = bench.host(5);
    let fill = "label:Fill the window";
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert!(bottom_of(&phone, "id:terminal")? >= bottom_of(&phone, LINE)?, "the terminal covers the Line");
    assert_eq!(phone.screen().count(fill)?, 0, "nothing to fill: it fills the phone already");
    phone.press("label:Hide the terminal")?;
    phone.wait_for_gone("id:terminal", GONE)?;
    let mut wider = bench.app(COLUMN);
    wider.wait_for("Nothing here yet")?;
    compose(&mut wider)?;
    wider.press("id:computer-tools")?;
    wider.wait_for("id:terminal-button")?;
    wider.press("id:terminal-button")?;
    wider.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert!(bottom_of(&wider, "id:terminal")? < top_of(&wider, LINE)?, "the terminal stands above the Line");
    assert_eq!(wider.screen().count(fill)?, 1, "and offers to fill the screen");
    Ok(())
}

#[test]
fn on_a_computer_what_a_shell_prints_while_the_terminal_is_away_is_in_its_place_when_it_comes_back()
-> Result<(), String> {
    let bench = Bench::new("away");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    // A zsh of its own, whatever the person's: before each prompt it writes `%` and a line of
    // spaces, which only a terminal as wide as the shell takes it to be wraps where it should.
    type_keys(&mut app, "zsh -f\nsleep 1; echo late\n")?;
    app.press("label:Hide the terminal")?;
    app.wait(GONE)?;
    app.press("id:terminal-button")?;
    app.wait_for("text:/^late$/")?;
    let stray = app.screen().count("text:/^%\\s+\\S/")?;
    assert_eq!(stray, 0, "the prompt starts its own line, its first letter not at the end of the `%` line");
    Ok(())
}

#[test]
fn on_a_computer_the_keys_of_the_lines_list_are_the_terminals_while_it_has_the_keyboard() -> Result<(), String> {
    let bench = Bench::new("list-keys");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/")?;
    app.wait_for("label:Use /review")?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    type_keys(&mut app, "echo again\n")?;
    app.wait_for("text:/^again$/")?;
    app.press_keys(&["up", "enter"])?;
    app.wait_until("the shell's history to run it again", GONE * 10, |screen| {
        screen.count("text:/^again$/").unwrap_or(0) == 2
    })?;
    app.wait_for("label:Use /review")?;
    Ok(())
}

/// The sizes the terminal shows as `stty size` prints one: its rows, then its columns.
#[cfg(unix)]
fn sizes(screen: &nsh_testing::Screen) -> Vec<String> {
    let number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let size = |text: &&str| text.split_once(' ').is_some_and(|(rows, cols)| number(rows) && number(cols));
    screen.texts().into_iter().filter(size).map(str::to_owned).collect()
}

#[cfg(unix)]
#[test]
fn on_a_computer_a_shell_starts_at_the_size_its_pane_shows_it_at() -> Result<(), String> {
    use std::sync::{Arc, Mutex};

    use icebow_client::{Client, Host, Link, Update};

    let bench = Bench::new("sized");
    let _host = bench.host(5);
    // Another device on the host hears of each shell as it starts, at the size it starts at; the
    // host does not tell of a resize after.
    let (linked, started) = (Arc::new(Mutex::new(false)), Arc::new(Mutex::new(None::<String>)));
    let (links, hears) = (linked.clone(), started.clone());
    let watcher = Client::connect(Host::Here(bench.home.clone()), move |update| match update {
        Update::Link(link) => *links.lock().unwrap() = link == Link::Connected,
        Update::Terminals(shells) => {
            let mut started = hears.lock().unwrap();
            if started.is_none() {
                *started = shells.first().map(|shell| format!("{} {}", shell.rows, shell.cols));
            }
        }
        _ => {}
    });
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_until("the other device to be there", GONE, |_| *linked.lock().unwrap())?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    type_keys(&mut app, "stty size\n")?;
    app.wait_until("its size", GONE * 10, |screen| !sizes(screen).is_empty())?;
    watcher.close();
    let shown = sizes(app.screen()).remove(0);
    assert_eq!(started.lock().unwrap().clone(), Some(shown), "it started at the size it is shown at");
    Ok(())
}

#[test]
fn on_a_computer_reopening_a_hidden_terminal_or_pressing_its_controls_keeps_the_keyboard() -> Result<(), String> {
    let bench = Bench::new("refocus");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    app.press("label:Hide the terminal")?;
    app.wait_for_gone("id:terminal", GONE)?;

    app.press("id:terminal-button")?;
    app.wait_for("id:terminal")?;
    type_keys(&mut app, "echo reopened\n")?;
    app.wait_for("text:/^reopened$/")?;

    app.press("label:Fill the window")?;
    type_keys(&mut app, "echo filled\n")?;
    app.wait_for("text:/^filled$/")?;

    app.press("label:Back to a window")?;
    type_keys(&mut app, "echo float\n")?;
    app.wait_for("text:/^float$/")?;
    Ok(())
}

#[test]
fn on_a_computer_closing_an_overlay_does_not_steal_the_keyboard_from_the_terminal() -> Result<(), String> {
    let bench = Bench::new("overlay-focus");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    crate::git::github::on_github(&bench, "overlay-repo", false);
    app.wait_for("id:open-github")?;
    app.type_text(LINE, "draft")?;
    app.wait_for("text:/^draft$/")?;
    app.press("id:open-github")?;
    app.wait_for("id:result")?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    // Closing the overlay behind the terminal must not hand focus back to the Line.
    app.press("label:Back to sessions")?;
    app.wait_for_gone("id:result", GONE)?;
    app.press_keys(&["x"])?;
    app.wait(Duration::from_millis(100))?;
    assert_eq!(app.screen().count("text:/draftx/")?, 0, "the Line must not reclaim focus");
    Ok(())
}

#[test]
fn right_stage_docks_beside_line_auto_parks_inbox_on_medium_width_and_supports_vertical_split() -> Result<(), String> {
    let bench = Bench::new("right-stage");
    let _emulator = Emulator::start();
    let _host = bench.host(5);

    // Medium width (1100 < 1180): opening Stage auto-parks Inbox and restores it on close,
    // while New session stays accessible in the top bar.
    let mut medium = bench.mac(PANES);
    medium.wait_for("Nothing here yet")?;
    medium.wait_for("id:inbox")?;
    assert!(in_the_bar(medium.screen(), NEW), "New session is in the top bar");

    medium.press("id:terminal-button")?;
    medium.wait_for("id:terminal")?;
    medium.wait_for_gone("id:inbox", GONE)?;
    assert!(in_the_bar(medium.screen(), NEW), "New session stays visible while Inbox is auto-parked");

    let line = medium.screen().layout(LINE)?.ok_or("Line is not laid out")?.bounds;
    let stage = medium.screen().layout("id:stage")?.ok_or("Stage is not laid out")?.bounds;
    assert!(
        stage.origin.x.0 >= line.origin.x.0 + line.size.width.0 - 1.0,
        "Docked Stage sits beside the Line without covering it: stage={stage:?}, line={line:?}"
    );

    // Opening Simulator alongside Terminal reveals the Stage switcher and vertical Split below.
    medium.wait_for_within("id:simulator-button", GONE * 5)?;
    medium.press("id:simulator-button")?;
    medium.wait_for("id:simulator")?;
    medium.wait_for("label:Split below")?;
    medium.press("label:Split below")?;
    medium.wait_for("id:stage-split-resize")?;
    let sim = medium.screen().layout("id:simulator")?.ok_or("Simulator not laid out")?.bounds;
    let term = medium.screen().layout("id:terminal")?.ok_or("Terminal not laid out")?.bounds;
    assert!(
        term.origin.y.0 >= sim.origin.y.0 + sim.size.height.0 - 2.0,
        "Terminal splits below Simulator inside Right Stage: sim={sim:?}, term={term:?}"
    );

    // Closing both surfaces closes the Stage and restores the auto-parked Inbox.
    medium.press("label:Hide the terminal")?;
    medium.press("label:Hide the simulator")?;
    medium.wait_for_gone("id:stage", GONE)?;
    medium.wait_for("id:inbox")?;

    // Wide width (1240 >= 1180): Inbox, Chat + Line, and Right Stage all coexist.
    let mut wide = bench.mac(1240.0);
    wide.wait_for("Nothing here yet")?;
    wide.wait_for("id:inbox")?;
    wide.press("id:terminal-button")?;
    wide.wait_for("id:terminal")?;
    assert_eq!(wide.screen().count("id:inbox")?, 1, "Inbox stays visible at wide width");
    let wide_inbox = wide.screen().layout("id:inbox")?.ok_or("Inbox not laid out")?.bounds;
    let wide_line = wide.screen().layout(LINE)?.ok_or("Line not laid out")?.bounds;
    let wide_stage = wide.screen().layout("id:stage")?.ok_or("Stage not laid out")?.bounds;
    assert!(wide_line.origin.x.0 >= wide_inbox.origin.x.0 + wide_inbox.size.width.0 - 1.0);
    assert!(wide_stage.origin.x.0 >= wide_line.origin.x.0 + wide_line.size.width.0 - 1.0);
    Ok(())
}

#[test]
fn on_a_phone_and_tablet_swipe_gestures_control_sidebar_and_right_stage() -> Result<(), String> {
    let bench = Bench::new("touch-pane-swipes");
    let _host = bench.host(5);

    // 1. iPad: swipe left on Sessions sidebar hides it; left-edge swipe right reveals it.
    let mut tablet = bench.app(PANES);
    tablet.wait_for("Nothing here yet")?;
    tablet.wait_for("id:sidebar-pane")?;
    tablet.drag(
        "id:sidebar-pane",
        nsh_engine::Point::new(Points(-160.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    tablet.wait_for("id:sidebar-edge")?;
    tablet.wait_for_gone("id:sidebar-pane", GONE)?;
    tablet.drag(
        "id:sidebar-edge",
        nsh_engine::Point::new(Points(160.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    tablet.wait_for("id:sidebar-pane")?;

    // 2. iPad: right-edge swipe left opens Terminal in docked Stage; swipe right on Stage edge closes it.
    tablet.wait_for("id:stage-edge")?;
    tablet.drag(
        "id:stage-edge",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    tablet.wait_for("id:terminal")?;
    tablet.wait_for("id:stage-close-swipe")?;
    tablet.drag(
        "id:stage-close-swipe",
        nsh_engine::Point::new(Points(200.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    tablet.wait_for_gone("id:terminal", GONE)?;
    tablet.wait_for("id:stage-edge")?;

    // 3. iPhone: downward swipe on Stage sheet grabber dismisses Terminal; short drag snaps back.
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_for("id:terminal")?;
    phone.wait_for("id:stage-sheet-grabber")?;
    phone.drag(
        "id:stage-sheet-grabber",
        nsh_engine::Point::new(Points(0.0), Points(30.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for("id:terminal")?;
    phone.drag(
        "id:stage-sheet-grabber",
        nsh_engine::Point::new(Points(0.0), Points(220.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for_gone("id:terminal", GONE)?;
    Ok(())
}

#[test]
fn on_a_phone_the_terminal_shows_the_key_bar_and_sends_modifiers_arrows_and_symbols() -> Result<(), String> {
    let bench = Bench::new("mobile-key-bar");
    let _host = bench.host(5);

    // Desktop keeps the terminal clear of the mobile key bar.
    let mut mac = bench.mac(PANES);
    mac.wait_for("Nothing here yet")?;
    mac.press("id:terminal-button")?;
    mac.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert_eq!(mac.screen().count("id:terminal-key-bar")?, 0, "desktop does not show the mobile key bar");
    drop(mac);

    // Phone (390pt): core keys fit on screen without scrolling and drive the live shell.
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert_eq!(phone.screen().count("id:terminal-key-bar")?, 0, "key bar stays hidden while software keyboard is down");
    phone.set_environment("keyboard-up", |env: &mut nsh_core::platform::Environment| {
        env.keyboard_height = Points(301.0);
    })?;
    phone.wait_for("id:terminal-key-bar")?;

    let bar = phone.screen().layout("id:terminal-key-bar")?.ok_or("key bar not laid out")?.bounds;
    assert!(bar.size.height.0 >= 44.0, "mobile key bar meets 44pt touch height: {bar:?}");

    for core in [
        "label:Escape",
        "label:Tab",
        "label:Control",
        "label:Alt",
        "label:Shift",
        "id:terminal-direction-wheel",
        "label:Hide keyboard",
    ] {
        let key = phone.screen().layout(core)?.ok_or_else(|| format!("{core} not laid out"))?.bounds;
        assert!(
            key.origin.x.0 >= 0.0 && key.origin.x.0 + key.size.width.0 <= PHONE + 0.5,
            "{core} must fit inside the 390pt viewport without scrolling: {key:?}"
        );
    }

    for extra in [
        "label:Home",
        "label:End",
        "label:Page Up",
        "label:Page Down",
        "label:Slash",
        "label:Hyphen",
        "label:Pipe",
        "label:Tilde",
    ] {
        assert_eq!(phone.screen().count(extra)?, 1, "{extra} should be present in the key bar");
    }

    // 1. Direction wheel drag up recalls history in the live shell.
    type_keys(&mut phone, "echo keybarok\n")?;
    phone.wait_for("text:/^keybarok$/")?;
    phone.drag(
        "id:terminal-direction-wheel",
        nsh_engine::Point::new(Points(0.0), Points(-20.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.press_keys(&["enter"])?;
    phone.wait_until("Up direction wheel to re-run previous command", GONE * 10, |screen| {
        screen.count("text:/^keybarok$/").unwrap_or(0) >= 2
    })?;

    // 2. Sticky Ctrl + c interrupts a running process and automatically disarms.
    type_keys(&mut phone, "sleep 30\n")?;
    phone.wait(Duration::from_millis(150))?;
    phone.press("label:Control")?;
    phone.press_keys(&["c"])?;
    type_keys(&mut phone, "echo aftersigint\n")?;
    phone.wait_for_within("text:/^aftersigint$/", GONE * 10)?;

    // 3. Direction wheel drag left + sticky Shift edits mid-line and uppercases the next character.
    type_keys(&mut phone, "echo ab")?;
    phone.drag(
        "id:terminal-direction-wheel",
        nsh_engine::Point::new(Points(-20.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.press("label:Shift")?;
    phone.press_keys(&["x", "enter"])?;
    phone.wait_for_within("text:/^aXb$/", GONE * 10)?;

    // 4. Quick symbol key inserts `/` directly into the shell.
    type_keys(&mut phone, "echo a")?;
    phone.press("label:Slash")?;
    type_keys(&mut phone, "b\n")?;
    phone.wait_for_within("text:/^a\\/b$/", GONE * 10)?;
    Ok(())
}

#[test]
fn on_a_phone_the_terminal_keeps_the_latest_line_above_the_keyboard_and_scrolls_to_it_on_input() -> Result<(), String> {
    let bench = Bench::new("phone-terminal-keyboard");
    let _host = bench.host(5);
    let mut config = EngineConfig::new(Root::of::<icebow::App>().links_json(include_str!("../../../nsh.json")));
    config.viewport = Size::new(Points(393.0), Points(852.0));
    config.environment.os = nsh_core::platform::Os::Ios;
    config.environment.idiom = nsh_core::platform::Idiom::Phone;
    config.environment.safe_area =
        nsh_core::geometry::Edges { top: Points(59.0), right: Points(0.0), bottom: Points(34.0), left: Points(0.0) };
    let mut phone = Headless::start(config).unwrap();
    phone.wait_for("Nothing here yet")?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;

    // Print enough output to overflow the viewport before the keyboard rises.
    type_keys(&mut phone, "seq 1 60; echo firstmarker\n")?;
    phone.wait_for("text:/^firstmarker$/")?;

    // Raise the software keyboard: the terminal shrinks above it and keeps the latest line visible,
    // while the hidden input sink stays at the top of the terminal clear of the keyboard.
    let keyboard_top = 852.0 - 301.0;
    phone.set_environment("keyboard-up", |env: &mut nsh_core::platform::Environment| {
        env.keyboard_height = Points(301.0);
        env.keyboard_duration = 250.0;
    })?;
    phone.wait(Duration::from_millis(200))?;

    let term = phone.screen().layout("id:terminal")?.ok_or("terminal is not laid out")?;
    let term_bottom = term.bounds.origin.y.0 + term.bounds.size.height.0;
    assert!(term_bottom <= keyboard_top + 0.5, "terminal must stop above the keyboard ({keyboard_top}pt): {term:?}");
    let sink = phone.screen().layout("label:/^Terminal$/")?;
    if let Some(sink) = sink {
        let sink_bottom = sink.bounds.origin.y.0 + sink.bounds.size.height.0;
        assert!(
            sink_bottom < keyboard_top - 12.0,
            "hidden terminal input must stay clear of the keyboard so iOS does not pan the root: {sink:?}"
        );
    }
    let first = phone.screen().layout("text:/^firstmarker$/")?.ok_or("firstmarker not laid out")?;
    assert!(
        !first.clipped && first.bounds.origin.y.0 + first.bounds.size.height.0 <= keyboard_top + 0.5,
        "latest line must remain visible above the keyboard after keyboard opens: {first:?}"
    );

    // Additional output while the keyboard is up keeps following the latest line above the keyboard.
    type_keys(&mut phone, "seq 61 120; echo secondmarker\n")?;
    phone.wait_for("text:/^secondmarker$/")?;
    let second = phone.screen().layout("text:/^secondmarker$/")?.ok_or("secondmarker not laid out")?;
    assert!(
        !second.clipped && second.bounds.origin.y.0 + second.bounds.size.height.0 <= keyboard_top + 0.5,
        "new latest line must be visible above the keyboard: {second:?}"
    );
    Ok(())
}

#[test]
fn on_a_computer_resizing_the_terminal_does_not_steal_keyboard_focus_from_the_line() -> Result<(), String> {
    let bench = Bench::new("resize-no-steal");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("id:terminal-button")?;
    app.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;

    app.type_text(LINE, "draft")?;
    app.wait_for("text:/^draft$/")?;

    // Resizing the window resizes the open terminal (past its 80ms settle delay); the terminal
    // must not reclaim keyboard focus from the Line.
    app.set_viewport(Size::new(Points(1240.0), Points(800.0)))?;
    app.wait(Duration::from_millis(200))?;
    app.press_keys(&["o", "k"])?;
    app.wait_for("text:/^draftok$/")?;
    Ok(())
}

#[test]
fn on_a_phone_dismissing_the_keyboard_does_not_reclaim_terminal_focus_on_resize() -> Result<(), String> {
    let bench = Bench::new("phone-kb-dismiss");
    let _host = bench.host(5);
    let mut phone = bench.touch(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;

    // Keyboard opens, then the user dismisses it: the terminal expands as keyboard_height returns
    // to 0, and its settled resize must not re-focus the terminal (which would bounce the keyboard
    // back open on iOS).
    phone.set_environment("the keyboard comes up", |e| e.keyboard_height = Points(300.0))?;
    phone.wait(Duration::from_millis(200))?;
    let focus_count = |phone: &Headless| {
        phone.screen().commands().iter().filter(|(_, cmd)| matches!(cmd, nsh_core::Command::Focus)).count()
    };
    let sink = phone.screen().id("id:terminal >> label:Terminal")?;
    let before = focus_count(&phone);
    phone.engine().control().dispatch_event(sink, nsh_core::EventKind::Blur, nsh_core::EventPayload::None);
    phone.settle();
    phone.set_environment("the keyboard goes", |e| e.keyboard_height = Points(0.0))?;
    phone.wait(Duration::from_millis(200))?;
    assert_eq!(focus_count(&phone), before, "dismissing the keyboard must not let terminal resize send Focus again");
    Ok(())
}

#[test]
fn on_a_phone_dismissing_the_keyboard_keeps_short_terminal_output_anchored_at_the_top() -> Result<(), String> {
    let bench = Bench::new("phone-term-top-anchor");
    let _host = bench.host(5);
    let mut config = EngineConfig::new(Root::of::<icebow::App>().links_json(include_str!("../../../nsh.json")));
    config.viewport = Size::new(Points(393.0), Points(852.0));
    config.environment.os = nsh_core::platform::Os::Ios;
    config.environment.idiom = nsh_core::platform::Idiom::Phone;
    config.environment.safe_area =
        nsh_core::geometry::Edges { top: Points(59.0), right: Points(0.0), bottom: Points(34.0), left: Points(0.0) };
    let mut phone = Headless::start(config).unwrap();
    phone.wait_for("Nothing here yet")?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;

    phone.set_environment("keyboard-up", |env: &mut nsh_core::platform::Environment| {
        env.keyboard_height = Points(301.0);
        env.keyboard_duration = 250.0;
    })?;
    phone.wait(Duration::from_millis(150))?;
    type_keys(&mut phone, "clear; echo topmarker\n")?;
    phone.wait_for("text:/^topmarker$/")?;

    let before_y =
        phone.screen().layout("text:/^topmarker$/")?.ok_or("topmarker not laid out before dismiss")?.bounds.origin.y.0;

    // Immediately after dismissing the keyboard (before the 80ms resize settle fires), short
    // terminal content must stay anchored at the top instead of jumping down to the middle.
    phone.set_environment("keyboard-down", |env: &mut nsh_core::platform::Environment| {
        env.keyboard_height = Points(0.0);
        env.keyboard_duration = 250.0;
    })?;
    phone.settle();
    let during_y =
        phone.screen().layout("text:/^topmarker$/")?.ok_or("topmarker not laid out during dismiss")?.bounds.origin.y.0;
    assert!(
        (during_y - before_y).abs() < 34.0,
        "terminal lines must stay anchored at top when keyboard dismisses: before={before_y}, during={during_y}"
    );
    Ok(())
}

#[test]
fn switching_terminal_computers_keeps_each_hosts_terminal_mounted_without_unmounting() -> Result<(), String> {
    let bench_a = Bench::new("term-switch-a");
    let home_b = std::env::temp_dir().join(format!("mf-app-term-switch-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home_b);
    std::fs::create_dir_all(&home_b).unwrap();
    std::fs::write(home_b.join("prefs"), "welcomed=role,agents,history,permissions,phone\n").unwrap();

    let host_a = icebowd::start(Config {
        home: bench_a.home.clone(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let host_b = icebowd::start(Config {
        home: home_b.clone(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();

    let wait_call = |home: &std::path::Path, call: icebow_proto::Call| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match icebow_client::ask_once(home, call.clone()) {
                Ok(v) => return v,
                Err(_) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                Err(why) => panic!("host call failed: {why}"),
            }
        }
    };
    wait_call(&bench_a.home, icebow_proto::Call::Set { key: "name".into(), value: "AlphaMac".into() });
    wait_call(&home_b, icebow_proto::Call::Set { key: "name".into(), value: "BetaPC".into() });
    let pair = wait_call(&home_b, icebow_proto::Call::Invite {});
    let code: String = pair
        .get("code")
        .and_then(|v| v.as_str())
        .expect("pairing code")
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();

    // Pair AlphaMac's client with BetaPC by entering BetaPC's pairing code in Settings -> Devices.
    let mut app = bench_a.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:/^Settings/")?;
    app.wait_for("id:settings >> text:/^Devices$/")?;
    app.press("id:settings >> text:/^Devices$/")?;
    app.wait_for("text:/^Add a computer/")?;
    app.press("text:/^Add a computer/")?;
    app.wait_for("label:Pairing code")?;
    app.type_text("label:Pairing code", &code)?;
    app.wait_for_gone("id:settings", Duration::from_secs(10))?;

    // Open Terminal on AlphaMac and run a command.
    app.press("id:terminal-button")?;
    app.wait_until("AlphaMac shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    type_keys(&mut app, "echo hostalpha\n")?;
    app.wait_for("text:/^hostalpha$/")?;
    let alpha_sink = app.screen().id("id:terminal >> label:Terminal")?;

    // Switch to BetaPC via the terminal computer picker and run a command there.
    app.wait_for("label:/^Terminal computer: This Mac$/")?;
    app.press("label:/^Terminal computer: This Mac$/")?;
    app.wait_for("label:/^BetaPC$/")?;
    app.press("label:/^BetaPC$/")?;
    app.wait_for("label:/^Terminal computer: BetaPC$/")?;
    app.wait_until("BetaPC shell", GONE * 10, |screen| {
        screen.count("text:/Starting/").unwrap_or(1) == 0
            && screen.count("id:terminal >> label:Terminal").unwrap_or(0) == 1
    })?;
    app.wait(Duration::from_millis(300))?;
    type_keys(&mut app, "echo hostbeta\n")?;
    app.wait_for("text:/^hostbeta$/")?;
    let beta_sink = app.screen().id("id:terminal >> label:Terminal")?;
    assert_ne!(alpha_sink, beta_sink, "each host owns its own mounted terminal sink");

    // Switch back to This Mac: its terminal stays mounted (same ElementId) with its rendered output
    // intact immediately, without unmounting/remounting or blanking.
    app.press("label:/^Terminal computer: BetaPC$/")?;
    app.wait_for("label:/^This Mac$/")?;
    app.press("label:/^This Mac$/")?;
    app.wait_for("label:/^Terminal computer: This Mac$/")?;
    assert_eq!(
        app.screen().id("id:terminal >> label:Terminal")?,
        alpha_sink,
        "switching back to This Mac must keep its terminal mounted rather than recreating it"
    );
    assert!(
        app.screen().count("text:/^hostalpha$/")? >= 1,
        "This Mac's terminal output must remain visible immediately with no blank flash"
    );

    // Switch back to BetaPC: its terminal is also still mounted and immediately populated.
    app.press("label:/^Terminal computer: This Mac$/")?;
    app.wait_for("label:/^BetaPC$/")?;
    app.press("label:/^BetaPC$/")?;
    app.wait_for("label:/^Terminal computer: BetaPC$/")?;
    assert_eq!(
        app.screen().id("id:terminal >> label:Terminal")?,
        beta_sink,
        "switching back to BetaPC must keep its terminal mounted rather than recreating it"
    );
    assert!(
        app.screen().count("text:/^hostbeta$/")? >= 1,
        "BetaPC's terminal output must remain visible immediately with no blank flash"
    );

    drop(app);
    drop(host_b);
    drop(host_a);
    let _ = std::fs::remove_dir_all(&home_b);
    Ok(())
}

#[test]
fn on_a_phone_the_terminal_uses_the_floating_tab_dock_minimap_and_horizontal_swipe_paging() -> Result<(), String> {
    let bench = Bench::new("phone-tab-dock");
    let _host = bench.host(5);

    // Desktop keeps its top tab strip without the mobile floating dock or minimap HUD.
    let mut desktop = bench.mac(PANES);
    desktop.wait_for("Nothing here yet")?;
    desktop.press("id:terminal-button")?;
    desktop.wait_until("desktop shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert_eq!(desktop.screen().count("id:terminal-tab-dock")?, 0, "desktop does not show the mobile tab dock");
    assert_eq!(desktop.screen().count("id:terminal-minimap-hud")?, 0, "desktop does not show the mobile minimap");
    drop(desktop);

    // Phone (390pt): clean header + floating bottom `+` on single tab, expanding into the Rex-style
    // frosted pill dock `[ >_ >_ ] [+]` + transient top-right spatial minimap HUD + horizontal swipe paging.
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.press("id:computer-tools")?;
    phone.wait_for("id:terminal-button")?;
    phone.press("id:terminal-button")?;
    phone.wait_until("first shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;

    phone.wait_for("id:terminal-active-tab")?;
    phone.wait_for("id:terminal-more-actions")?;
    phone.wait_for("id:terminal-tab-dock")?;
    phone.wait_for("id:terminal-tab-add")?;
    assert_eq!(phone.screen().count("id:terminal-tab-pill")?, 0, "single tab hides the pill capsule");
    assert_eq!(phone.screen().count("id:terminal-minimap-hud")?, 0, "single tab hides the minimap HUD");

    type_keys(&mut phone, "echo docktabone\n")?;
    phone.wait_for_within("text:/^docktabone$/", GONE * 10)?;

    // Tapping `+` opens tab 2, reveals the frosted pill dock, and flashes the top-right minimap HUD.
    phone.press("id:terminal-tab-add")?;
    phone.wait_until("second shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    phone.wait_for("id:terminal-tab-pill")?;
    phone.wait_for("id:terminal-dock-tab-0")?;
    phone.wait_for("id:terminal-dock-tab-1")?;
    phone.wait_for("id:terminal-minimap-hud")?;
    phone.set_environment("keyboard-up", |env: &mut nsh_core::platform::Environment| {
        env.keyboard_height = Points(301.0);
    })?;
    phone.wait_for("id:terminal-key-bar")?;

    let pill = phone.screen().layout("id:terminal-tab-pill")?.ok_or("missing tab pill")?.bounds;
    let add = phone.screen().layout("id:terminal-tab-add")?.ok_or("missing tab add")?.bounds;
    let dock = phone.screen().layout("id:terminal-tab-dock")?.ok_or("missing tab dock")?.bounds;
    let key_bar = phone.screen().layout("id:terminal-key-bar")?.ok_or("missing key bar")?.bounds;
    let hud = phone.screen().layout("id:terminal-minimap-hud")?.ok_or("missing minimap HUD")?.bounds;
    assert!(pill.origin.x.0 >= 0.0 && add.origin.x.0 + add.size.width.0 <= PHONE + 0.5, "dock fits inside 390pt");
    assert!(pill.origin.x.0 + pill.size.width.0 < add.origin.x.0, "pill and + stay cleanly separated");
    assert!(dock.origin.y.0 + dock.size.height.0 <= key_bar.origin.y.0 + 0.5, "dock sits cleanly above key bar");
    assert!(hud.origin.x.0 > PHONE * 0.5, "minimap HUD floats in top-right quadrant: {hud:?}");

    type_keys(&mut phone, "echo docktabtwo\n")?;
    phone.wait_for_within("text:/^docktabtwo$/", GONE * 10)?;

    // Tap tab 0 in the bottom dock to jump back to tab 1.
    phone.press("id:terminal-dock-tab-0")?;
    phone.wait_for_within("text:/^docktabone$/", GONE * 5)?;

    // Horizontal swipe left across the terminal switches back to tab 2.
    phone.drag(
        "id:terminal-pager",
        nsh_engine::Point::new(Points(-180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for_within("text:/^docktabtwo$/", GONE * 5)?;

    // Horizontal swipe right switches back to tab 1.
    phone.drag(
        "id:terminal-pager",
        nsh_engine::Point::new(Points(180.0), Points(0.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for_within("text:/^docktabone$/", GONE * 5)?;
    Ok(())
}

#[test]
fn on_a_mac_cmd_w_closes_focused_terminal_panes_and_yields_when_line_is_focused() -> Result<(), String> {
    let bench = Bench::new("cmd-w-terminal");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    let shells = "label:/^Terminal($| \u{00b7} )/";
    app.press("id:terminal-button")?;
    app.wait_until("first shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    assert_eq!(app.screen().count(shells)?, 2, "button + first shell");

    // Split right with Cmd+D so two terminal panes are open.
    app.press_key("cmd+d")?;
    app.wait_until("split shell", GONE * 10, |screen| {
        screen.count(shells).unwrap_or(0) == 3 && screen.count("text:/Starting/").unwrap_or(1) == 0
    })?;

    // Moving focus back to the Line composer releases Cmd+W from Terminal.
    app.type_text(LINE, "hi")?;
    app.wait_for("text:/^hi$/")?;
    app.press_key("cmd+w")?;
    assert_eq!(app.screen().count(shells)?, 3, "Cmd+W while Line is focused must not close unfocused Terminal panes");

    // Refocusing a terminal pane captures Cmd+W and closes only that split pane.
    app.press("id:terminal-pane-header-2")?;
    app.press_key("cmd+w")?;
    app.wait_until("split pane to close", GONE * 10, |screen| screen.count(shells).unwrap_or(0) == 2)?;

    // Pressing Cmd+W again closes the last remaining shell, hides Terminal, and returns focus to the Line.
    app.press_key("cmd+w")?;
    app.wait_until("terminal surface to close", GONE * 10, |screen| screen.count(shells).unwrap_or(0) == 1)?;
    app.press_keys(&["o", "k"])?;
    app.wait_for("text:/^hiok$/")?;
    Ok(())
}
