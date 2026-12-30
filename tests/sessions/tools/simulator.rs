use crate::*;

#[test]
fn on_a_phone_the_simulator_fills_the_screen_across_and_the_line_comes_and_goes_with_its_bar() -> Result<(), String> {
    let mut bench = Bench::new("phone-simulator");
    let _emulator = Emulator::start(&mut bench);
    let _host = bench.host(5);
    let (fill, back) = ("label:Fill the window", "label:Back to a window");
    let (show, hide) = ("label:Show the bar", "label:Hide the bar");
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.press("id:computer-tools")?;
    phone.wait_for_within("id:simulator-button", GONE * 5)?;
    let line = top_of(&phone, LINE)?;
    phone.press("id:simulator-button")?;
    phone.wait_for("id:simulator")?;
    let shown = phone.screen().layout("id:simulator")?.ok_or("the simulator is not laid out")?;
    assert!(shown.bounds.size.width.0 >= PHONE - 1.0, "the simulator fills the phone across");
    assert_eq!(phone.screen().count(fill)? + phone.screen().count(back)?, 0, "nothing to fill or shrink");
    phone.wait_for(hide)?;
    assert!(bottom_of(&phone, "id:simulator")? <= line + 0.5, "the Line shows with the bar");
    for tool in ["screenshot", "rotate", "home", "more"] {
        let tool = format!("id:simulator-{tool}");
        let at = phone.screen().layout(&tool)?.ok_or("a tool of the simulator is not laid out")?.bounds;
        assert!(at.origin.x.0 + at.size.width.0 <= PHONE, "{tool} is on the screen");
    }
    let name = phone.screen().layout("text:Pixel 8 API 35")?.ok_or("the simulator's name is not laid out")?.bounds;
    assert!(name.size.width.0 >= 60.0, "the tools leave room to tell which simulator it is: {name:?}");
    phone.wait_for_within(show, GONE * 2)?;
    assert!(bottom_of(&phone, "id:simulator")? > line, "the simulator covers the Line once the bar goes");
    phone.press(show)?;
    phone.wait_for(hide)?;
    assert!(bottom_of(&phone, "id:simulator")? <= line + 0.5, "the tab brings the Line back with the bar");
    phone.type_text(LINE, "The tab is too small")?;
    std::thread::sleep(GONE + Duration::from_secs(1));
    assert_eq!(phone.screen().count(hide)?, 1, "the bar and the Line stay while the Line is typed in");
    phone.press(hide)?;
    phone.wait_for(show)?;
    assert!(bottom_of(&phone, "id:simulator")? > line, "the tab covers the Line again");
    phone.press(show)?;
    phone.press("label:Hide the simulator")?;
    phone.wait_for_gone("id:simulator", GONE)?;
    let mut wider = bench.app(COLUMN);
    wider.wait_for("Nothing here yet")?;
    compose(&mut wider)?;
    wider.press("id:computer-tools")?;
    wider.wait_for_within("id:simulator-button", GONE * 5)?;
    wider.press("id:simulator-button")?;
    wider.wait_for("id:simulator")?;
    assert_eq!(wider.screen().count(fill)?, 1, "a wider screen's stands beside the conversation and offers to");
    wider.press("id:simulator-screenshot")?;
    wider.wait_for("text:/^Saved Pixel 8 API 35 screenshot\\.png to downloads\\.$/")?;
    let saved = bench.downloads_dir().join("Pixel 8 API 35 screenshot.png");
    let saved = std::fs::read(saved).map_err(|why| why.to_string())?;
    assert!(saved.starts_with(b"\x89PNG"), "the emulator's own picture, as it made it");
    assert!(!on_its_side(wider.screen()), "the emulator starts upright");
    wider.press("id:simulator-rotate")?;
    wider.wait_until("the picture to turn with the emulator", GONE * 2, on_its_side)?;
    Ok(())
}

#[test]
fn on_a_computer_every_tool_of_the_simulator_reaches_it() -> Result<(), String> {
    let mut bench = Bench::new("mac-simulator");
    let emulator = Emulator::start(&mut bench);
    let _host = bench.host(5);
    let mut mac = bench.mac(1200.0);
    mac.wait_for("Nothing here yet")?;
    mac.wait_for_within("id:simulator-button", GONE * 5)?;
    mac.press("id:simulator-button")?;
    mac.wait_for("id:simulator-more")?;
    for (item, command) in [
        ("App switcher", "input keyevent 187"),
        ("Lock", "input keyevent 26"),
        ("Switch light/dark", "cmd uimode night"),
    ] {
        assert!(!emulator.was_told(command), "{item} is yet to be chosen");
        mac.press("id:simulator-more")?;
        mac.wait_for(item)?;
        mac.press(item)?;
        mac.wait_until(item, GONE * 2, |_| emulator.was_told(command))?;
        mac.wait_for_gone(item, GONE)?;
    }
    mac.wait_until("the picture", GONE * 2, |screen| {
        screen.count("id:simulator-screen").is_ok_and(|shown| shown == 1)
    })?;
    assert!(!on_its_side(mac.screen()), "the emulator starts upright");
    mac.press("id:simulator-rotate")?;
    mac.wait_until("the picture to turn with the emulator", GONE * 2, on_its_side)?;
    mac.press("id:simulator-rotate")?;
    mac.wait_until("the picture to turn back", GONE * 2, |screen| !on_its_side(screen))?;
    Ok(())
}

fn on_its_side(screen: &nsh_testing::Screen) -> bool {
    let picture = screen.layout("id:simulator-screen").ok().flatten().map(|laid| laid.bounds.size);
    picture.is_some_and(|picture| picture.width.0 > picture.height.0)
}
