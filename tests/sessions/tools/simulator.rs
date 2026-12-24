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
    Ok(())
}
