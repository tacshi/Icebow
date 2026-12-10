use crate::*;

#[test]
fn preview_surface_opens_from_command_palette_and_closes_cleanly() -> Result<(), String> {
    let bench = Bench::new("preview-surface");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    // Open Command Palette (All mode) and launch Dev Preview.
    app.press_key("mod+shift+p")?;
    app.wait_for("id:command-palette")?;
    app.type_text("id:palette-input", "preview")?;
    app.wait_for("text:/Open Dev Preview/")?;
    app.press_key("enter")?;

    app.wait_for("id:preview")?;
    app.wait_for("id:preview-url-bar")?;
    app.wait_for("id:preview-pick-element")?;
    app.wait_for("id:preview-open-external")?;

    // Typing a port shortcut updates the address bar to localhost:<port>.
    app.clear("id:preview-url-bar")?;
    app.type_text("id:preview-url-bar", ":5173")?;
    app.press_key("enter")?;
    app.wait_until("preview url bar updates to localhost:5173", GONE, |screen| {
        screen.input_text("id:preview-url-bar").ok().flatten() == Some("localhost:5173")
    })?;

    // Rejecting non-loopback URLs shows inline guidance instead of leaving loopback.
    app.clear("id:preview-url-bar")?;
    app.type_text("id:preview-url-bar", "https://example.com")?;
    app.press_key("enter")?;
    app.wait_for("text:/Enter a loopback URL/")?;

    // Closing Preview dismisses the surface cleanly.
    app.press("label:Close preview")?;
    app.wait_for_gone("id:preview", GONE)?;
    Ok(())
}

#[test]
fn preview_surface_opens_as_sheet_and_receives_host_open_commands() -> Result<(), String> {
    let bench = Bench::new("preview-sheet-rpc");
    let _host = bench.host(5);
    let mut narrow = bench.mac(COLUMN);
    narrow.wait_for("Nothing here yet")?;

    // Dispatch a real host PreviewCommand::Open over altond -> Frame::PreviewCommand -> client UI.
    let home = bench.home.clone();
    let _caller = std::thread::spawn(move || {
        let _ = alton_client::ask_once(
            &home,
            alton_proto::Call::PreviewCommand {
                session: alton_proto::SessionId("w1".into()),
                command: alton_proto::PreviewCommand::Open {
                    url: "http://127.0.0.1:4321/demo".into(),
                    focus: alton_proto::PreviewFocus::Auto,
                },
            },
        );
    });

    narrow.wait_for("id:preview")?;
    narrow.wait_until("agent open command populates normalized localhost url", WAIT, |screen| {
        screen.input_text("id:preview-url-bar").ok().flatten() == Some("localhost:4321/demo")
    })?;

    narrow.press("label:Close preview")?;
    narrow.wait_for_gone("id:preview", GONE)?;
    Ok(())
}

#[test]
fn stage_and_preview_header_tooltips_open_below_their_buttons() -> Result<(), String> {
    let bench = Bench::new("preview-header-tooltips");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    // Open Preview in the docked Right Stage.
    app.press_key("mod+shift+p")?;
    app.wait_for("id:command-palette")?;
    app.type_text("id:palette-input", "preview")?;
    app.wait_for("text:/Open Dev Preview/")?;
    app.press_key("enter")?;
    app.wait_for("id:preview-open-external")?;
    app.wait_for("id:stage >> label:Fill the window")?;

    // Top-bar Stage and Preview buttons must place tooltips below their triggers so macOS
    // popup panels are not pushed down by the menu bar onto the button and stuck in a hover/hide
    // flash loop.
    for (button_sel, tip_sel) in [
        ("id:stage >> label:Fill the window", "text:/^Fill the window$/"),
        ("id:preview-open-external", "text:/^Open in system browser$/"),
    ] {
        app.hover(button_sel)?;
        app.wait_for(tip_sel)?;
        let button = app.screen().layout(button_sel)?.ok_or("button missing")?.bounds;
        let tip = app.screen().layout(tip_sel)?.ok_or("tooltip missing")?.bounds;
        assert!(
            tip.origin.y.0 >= button.origin.y.0 + button.size.height.0,
            "{button_sel} tooltip must open below its button: button={button:?} tip={tip:?}"
        );
    }

    Ok(())
}

#[test]
fn split_stage_keeps_preview_tab_reachable_when_third_tab_opens() -> Result<(), String> {
    let bench = Bench::new("preview-split-tabs");
    let _emulator = Emulator::start();
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    // Open Preview in docked Right Stage.
    app.press_key("mod+shift+p")?;
    app.wait_for("id:command-palette")?;
    app.type_text("id:palette-input", "preview")?;
    app.wait_for("text:/Open Dev Preview/")?;
    app.press_key("enter")?;
    app.wait_for("id:preview-url-bar")?;

    // Open Terminal alongside Preview, focus Preview, and split Terminal below it.
    app.press("id:terminal-button")?;
    app.wait_for("id:stage-switcher")?;
    app.wait_for("id:stage-tab-preview")?;
    app.wait_for("id:stage-tab-terminal")?;
    app.press("id:stage-tab-preview")?;
    app.wait_for("label:Split below")?;
    app.press("label:Split below")?;
    app.wait_for("id:stage-split-resize")?;
    app.wait_for_gone("id:stage-switcher", GONE)?;

    // Opening a 3rd tab (Simulator) must reveal the top switcher with Preview and Simulator
    // while keeping Terminal pinned in the bottom split and avoiding duplicate Stage actions.
    app.wait_for_within("id:simulator-button", GONE * 5)?;
    app.press("id:simulator-button")?;
    app.wait_for("id:simulator")?;
    app.wait_for("id:stage-switcher")?;
    app.wait_for("id:stage-tab-preview")?;
    app.wait_for("id:stage-tab-simulator")?;
    assert_eq!(app.screen().count("id:stage-tab-terminal")?, 0, "bottom split pane stays out of the top switcher bar");
    assert_eq!(app.screen().count("id:stage >> label:Unsplit panel")?, 1, "unsplit button is not duplicated");
    assert_eq!(app.screen().count("id:stage >> label:Fill the window")?, 1, "fill button is not duplicated");
    let sim = app.screen().layout("id:simulator")?.ok_or("Simulator not laid out")?.bounds;
    let term = app.screen().layout("id:terminal")?.ok_or("Terminal not laid out")?.bounds;
    assert!(
        term.origin.y.0 >= sim.origin.y.0 + sim.size.height.0 - 2.0,
        "Terminal stays split below the active top tab: sim={sim:?}, term={term:?}"
    );

    // Clicking Preview's tab brings Preview back to the top pane without disturbing the split.
    app.press("id:stage-tab-preview")?;
    app.wait_for("id:preview-url-bar")?;
    app.wait_for("id:stage-split-resize")?;

    // Keyboard tab cycling cycles top tabs only and keeps Terminal pinned below.
    app.press_key("mod+shift+]")?;
    app.wait_for("id:simulator")?;
    app.wait_for("id:stage-split-resize")?;

    // Closing Simulator via its tab pill brings Preview back as the sole top pane above Terminal
    // and hides the redundant switcher bar again.
    app.press("id:stage-tab-simulator >> label:Hide the simulator")?;
    app.wait_for_gone("id:stage-switcher", GONE)?;
    app.wait_for("id:preview-url-bar")?;
    app.wait_for("id:stage-split-resize")?;

    Ok(())
}
