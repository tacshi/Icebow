use super::*;

#[test]
fn on_a_phone_the_simulator_fills_the_screen_above_the_line_and_goes_under_the_terminal() -> Result<(), String> {
    let bench = Bench::new("phone-simulator");
    let _emulator = Emulator::start();
    let _host = bench.host(5);
    let (fill, back) = ("label:Fill the window", "label:Back to a window");
    let mut phone = bench.app(PHONE);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.wait_for_within("id:simulator-button", GONE * 5)?;
    phone.press("id:simulator-button")?;
    phone.wait_for("id:simulator")?;
    let shown = phone.screen().layout("id:simulator")?.ok_or("the simulator is not laid out")?;
    assert!(shown.bounds.size.width.0 >= PHONE - 1.0, "the simulator fills the phone across");
    assert!(bottom_of(&phone, "id:simulator")? <= top_of(&phone, LINE)?, "the Line stays in view under it");
    assert_eq!(phone.screen().count(fill)? + phone.screen().count(back)?, 0, "nothing to fill or shrink");
    phone.press("id:terminal-button")?;
    phone.wait_until("a shell", GONE * 10, |screen| screen.count("text:/Starting/").unwrap_or(1) == 0)?;
    phone.wait_for_gone("id:simulator", GONE)?;
    phone.press("label:Hide the terminal")?;
    phone.wait_for("id:simulator")?;
    let mut wider = bench.app(COLUMN);
    wider.wait_for("Nothing here yet")?;
    compose(&mut wider)?;
    wider.wait_for_within("id:simulator-button", GONE * 5)?;
    wider.press("id:simulator-button")?;
    wider.wait_for("id:simulator")?;
    assert_eq!(wider.screen().count(fill)?, 1, "a wider screen's stands beside the conversation and offers to");
    Ok(())
}
