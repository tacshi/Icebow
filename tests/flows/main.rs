//! The app's flows, headless: the real engine and the real screen, with no window.
//! `make shots` is where the look is checked.

use std::time::Duration;

use nsh_engine::{ColorScheme, EngineConfig, Environment, Points, Root, Size};
use nsh_testing::Headless;

const GONE: Duration = Duration::from_secs(2);

/// The app in a window `width` points wide, once its first screen is up.
fn start(width: f32) -> Headless {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(Points(width), Points(800.0)),
        ..EngineConfig::new(Root::of::<nsh_app_mayfly::Gallery>())
    })
    .unwrap();
    app.wait_for("Add a cache to the tax lookup").unwrap();
    app
}

fn computer() -> Headless {
    start(1100.0)
}

#[test]
fn the_gallery_shows_the_core_controls() -> Result<(), String> {
    let mut app = computer();
    for shown in ["Buttons", "Marks", "Chips", "Works", "The Line"] {
        app.wait_for(&format!("text:/^{shown}$/i"))?;
    }
    app.wait_for("label:Terminal")?;
    app.wait_for("storefront +2")?;
    app.wait_for("text:Say what you want…")?;
    Ok(())
}

#[test]
fn allowing_a_request_lets_the_work_run() -> Result<(), String> {
    let mut app = computer();
    app.wait_for("Install a package?")?;
    // The first "Allow once" is the sample in the Buttons section.
    app.press("text:Allow once >> nth=1")?;
    app.wait_for("Allowed once. Installing lru-cache")?;
    app.wait_for_gone("Install a package?", GONE)?;
    app.wait_for("Installing lru-cache")?;
    Ok(())
}

#[test]
fn denying_a_request_stops_the_work() -> Result<(), String> {
    let mut app = computer();
    app.press("text:Deny >> nth=1")?;
    app.wait_for("Stopped. You said no to installing lru-cache.")?;
    app.wait_for_gone("Install a package?", GONE)?;
    Ok(())
}

#[test]
fn stop_stops_the_work_it_belongs_to() -> Result<(), String> {
    let mut app = computer();
    // The running Work says so in its row and where it is open.
    assert_eq!(app.screen().count("text:Working")?, 2);
    // Three Stops: the sample button, the waiting Work's, and the running Work's.
    app.press("text:Stop >> nth=2")?;
    app.wait_for("Stopped by you.")?;
    app.wait_for_gone("text:Working", GONE)?;
    app.wait_for("Needs you")?;
    Ok(())
}

#[test]
fn a_row_pressed_anywhere_opens_its_work_and_takes_it_away() -> Result<(), String> {
    let mut app = computer();
    let step = "Finding every use of postcode in the three projects";
    app.wait_for(step)?;
    // Its title is in its row and where it is open: the row is first.
    app.press("Rename postcode to postalCode in the API and both apps")?;
    app.wait_for_gone(step, GONE)?;
    // The row's sentence is as much the row as its title is.
    app.press("text:storefront-web: updating the API types and the address form")?;
    app.wait_for(step)?;
    Ok(())
}

#[test]
fn the_line_starts_a_work_and_empties() -> Result<(), String> {
    let mut app = computer();
    // The first Line is the composer with its row of controls; the second is the bare one.
    let (field, send) = ("text:Say what you want…", "label:Send >> nth=0");
    assert!(!app.screen().enabled(send)?);
    app.type_text(field, "Tidy the changelog")?;
    assert!(app.screen().enabled(send)?);
    app.press(send)?;
    app.wait_for("Tidy the changelog")?;
    app.wait_for("text:Starting >> nth=0")?;
    app.wait_for(field)?;
    assert!(!app.screen().enabled(send)?);
    Ok(())
}

#[test]
fn a_line_with_nothing_under_it_is_a_line_of_its_own() -> Result<(), String> {
    let mut app = computer();
    assert_eq!(app.screen().count("label:Send")?, 3);
    // It carries words a Work showed, which can be dropped before asking.
    app.wait_for("went from about 310 ms to 1.9 s at 02:14")?;
    app.press("label:Ask without this")?;
    app.wait_for_gone("went from about 310 ms to 1.9 s at 02:14", GONE)?;
    app.type_text("text:Ask about this…", "Only here")?;
    assert!(app.screen().enabled("label:Send >> nth=1")?);
    assert!(!app.screen().enabled("label:Send >> nth=0")?);
    // Sent, it empties like the other.
    app.press("label:Send >> nth=1")?;
    app.wait_for("text:Ask about this…")?;
    Ok(())
}

#[test]
fn a_phone_gets_the_phone_form_and_a_wide_window_does_not() -> Result<(), String> {
    let mut phone = start(390.0);
    // On a phone with nothing typed, the Line's button is for talking.
    phone.wait_for("label:Talk")?;
    let mut wide = computer();
    wide.wait_for("label:Send")?;
    assert_eq!(wide.screen().count("label:Talk")?, 0);
    // The form follows the window when it is resized across the line.
    wide.set_viewport(Size::new(Points(390.0), Points(800.0)))?;
    wide.wait_for("label:Talk")?;
    Ok(())
}

#[test]
fn it_starts_in_the_dark_and_without_motion() -> Result<(), String> {
    let environment = Environment { color_scheme: ColorScheme::Dark, reduce_motion: true, ..Environment::default() };
    let mut app =
        Headless::start(EngineConfig { environment, ..EngineConfig::new(Root::of::<nsh_app_mayfly::Gallery>()) })
            .unwrap();
    app.wait_for("Add a cache to the tax lookup")?;
    app.press("text:Allow once >> nth=1")?;
    app.wait_for("Allowed once. Installing lru-cache")?;
    Ok(())
}

#[test]
fn a_prediction_shows_in_the_line_while_what_is_typed_begins_it() -> Result<(), String> {
    // The third Line predicts what will be said next: all of it shows while nothing is typed,
    // with the key that takes it.
    let mut app = computer();
    app.wait_for("text:Tab")?;
    app.wait_for("text:Add Thursday's times to the README")?;
    // What is typed begins it: the rest still shows.
    app.type_text("label:Say what you want >> nth=2", "Add Th")?;
    app.wait_for("text:ursday's times to the README")?;
    app.wait_for("text:Tab")?;
    // Something else typed, and it is gone.
    let mut other = computer();
    other.wait_for("text:Tab")?;
    other.type_text("label:Say what you want >> nth=2", "Something else")?;
    other.wait_for_gone("text:Tab", GONE)?;
    Ok(())
}

#[test]
fn on_a_phone_a_button_takes_the_prediction() -> Result<(), String> {
    let mut phone = start(390.0);
    phone.wait_for("text:Use")?;
    assert_eq!(phone.screen().count("text:Tab")?, 0);
    phone.press("text:Use")?;
    // Taken, it is what is typed: nothing is left to offer.
    phone.wait_for_gone("text:Use", GONE)?;
    Ok(())
}
