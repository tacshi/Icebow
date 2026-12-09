use super::*;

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
