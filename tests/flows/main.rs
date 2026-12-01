use std::time::Duration;

use nsh_core::platform::{Idiom, Os};
use nsh_engine::{ColorScheme, EngineConfig, Environment, Points, Root, Size};
use nsh_testing::Headless;

const GONE: Duration = Duration::from_secs(2);

fn on(width: f32, environment: Environment) -> Headless {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(Points(width), Points(800.0)),
        environment,
        ..EngineConfig::new(Root::of::<gannet::Gallery>())
    })
    .unwrap();
    app.wait_for("Add a cache to the tax lookup").unwrap();
    app
}

fn start(width: f32) -> Headless {
    on(width, Environment::default())
}

fn computer() -> Headless {
    on(1100.0, Environment { os: Os::MacOs, ..Environment::default() })
}

fn tablet() -> Headless {
    on(1100.0, Environment { idiom: Idiom::Pad, ..Environment::default() })
}

fn tall(app: &Headless, selector: &str) -> Result<f32, String> {
    let shown = app.screen().layout(selector)?.ok_or_else(|| format!("nothing is {selector}"))?;
    Ok(shown.bounds.size.height.0)
}

#[test]
fn the_gallery_shows_the_core_controls() -> Result<(), String> {
    let mut app = computer();
    for shown in ["Buttons", "Marks", "Chips", "Sessions", "The Line"] {
        app.wait_for(&format!("text:/^{shown}$/i"))?;
    }
    app.wait_for("label:Terminal")?;
    app.wait_for("label:Screen: its system is asking")?;
    app.wait_for("storefront +2")?;
    app.wait_for("text:/Say what you want…$/")?;
    Ok(())
}

#[test]
fn a_press_on_another_computers_screen_says_where_it_fell_and_a_password_is_sent_and_cleared() -> Result<(), String> {
    let mut app = computer();
    app.wait_for("text:Press the screen.")?;
    app.press("label:The computer\u{2019}s screen")?;
    app.wait_for("text:Pressed at 0.50 across and 0.50 down.")?;
    app.type_text("label:Type on the computer", "correct horse")?;
    app.press("text:Send")?;
    app.wait_for("text:Sent, and cleared.")?;
    Ok(())
}

#[test]
fn allowing_a_request_lets_the_session_run() -> Result<(), String> {
    let mut app = computer();
    app.wait_for("Install a package?")?;
    app.press("text:Allow once >> nth=1")?;
    app.wait_for("Allowed once. Installing lru-cache")?;
    app.wait_for_gone("Install a package?", GONE)?;
    app.wait_for("Installing lru-cache")?;
    Ok(())
}

#[test]
fn denying_a_request_stops_the_session() -> Result<(), String> {
    let mut app = computer();
    app.press("text:Deny >> nth=1")?;
    app.wait_for("Stopped. You said no to installing lru-cache.")?;
    app.wait_for_gone("Install a package?", GONE)?;
    Ok(())
}

#[test]
fn stop_stops_the_session_it_belongs_to() -> Result<(), String> {
    let mut app = computer();
    let working = "id:live-work >> text:storefront-web: updating the API types and the address form";
    app.wait_for(working)?;
    app.press("label:Stop")?;
    app.wait_for("text:/^Stopped \u{00b7} 3 steps$/")?;
    app.wait_for_gone(working, GONE)?;
    app.wait_for("Needs you")?;
    Ok(())
}

#[test]
fn a_row_pressed_anywhere_opens_its_session_and_takes_it_away() -> Result<(), String> {
    let mut app = computer();
    let working = "id:live-work >> text:storefront-web: updating the API types and the address form";
    app.wait_for(working)?;
    app.press("Rename postcode to postalCode in the API and both apps")?;
    app.wait_for_gone(working, GONE)?;
    app.press("text:storefront-web: updating the API types and the address form")?;
    app.wait_for(working)?;
    app.press(r"label:/^Working · 3 steps\. Show the steps$/")?;
    app.wait_for("Finding every use of postcode in the three projects")?;
    Ok(())
}

#[test]
fn the_line_starts_a_session_and_empties() -> Result<(), String> {
    let mut app = computer();
    let (field, send) = ("label:Say what you want >> nth=0", "label:Send >> nth=0");
    assert!(!app.screen().enabled(send)?);
    app.type_text(field, "Tidy the changelog")?;
    assert!(app.screen().enabled(send)?);
    app.press(send)?;
    app.wait_for("Tidy the changelog")?;
    app.wait_for("text:Starting >> nth=0")?;
    app.wait_for("text:/Say what you want…$/")?;
    assert!(!app.screen().enabled(send)?);
    Ok(())
}

#[test]
fn the_line_moves_and_cuts_with_the_control_keys_of_a_mac() -> Result<(), String> {
    let mut app = computer();
    let field = "label:Say what you want >> nth=0";
    app.type_text(field, "tide tables")?;
    app.press_key("ctrl+a")?;
    app.type_text(field, "<")?;
    app.press_key("ctrl+e")?;
    app.type_text(field, ">")?;
    app.wait_for("text:<tide tables>")?;
    for _ in 0..8 {
        app.press_key("ctrl+b")?;
    }
    app.press_key("ctrl+f")?;
    app.type_text(field, "_")?;
    app.wait_for("text:<tide _tables>")?;
    app.press_key("ctrl+k")?;
    app.wait_for("text:<tide _")?;
    app.press_key("shift+enter")?;
    app.type_text(field, "moon")?;
    app.press_key("ctrl+p")?;
    app.press_key("ctrl+a")?;
    app.type_text(field, "1 ")?;
    app.press_key("ctrl+n")?;
    app.press_key("ctrl+e")?;
    app.type_text(field, " 2")?;
    app.wait_for("text:1 <tide _")?;
    app.wait_for("text:moon 2")?;
    Ok(())
}

#[test]
fn a_line_with_nothing_under_it_is_a_line_of_its_own() -> Result<(), String> {
    let mut app = computer();
    assert_eq!(app.screen().count("label:Send")?, 3);
    let (first, second) = (
        "label:Quoted: went from about 310 ms to 1.9 s at 02:14",
        "label:Quoted: the cache was cold after the deploy, with your reply: Warm it before the switch",
    );
    app.wait_for(first)?;
    app.wait_for(second)?;
    app.wait_for("text:\u{201c}went from about 310 ms to 1.9 s at 02:14\u{201d}")?;
    app.wait_for("text:Warm it before the switch")?;
    assert!(app.screen().enabled("label:Send >> nth=1")?, "a reply to a quote is enough to send");
    app.press("label:Ask without this >> nth=0")?;
    app.wait_for_gone(first, GONE)?;
    app.wait_for(second)?;
    app.press("label:Ask without this")?;
    app.wait_for_gone(second, GONE)?;
    app.type_text("label:Say what you want >> nth=1", "Only here")?;
    assert!(app.screen().enabled("label:Send >> nth=1")?);
    assert!(!app.screen().enabled("label:Send >> nth=0")?);
    app.press("label:Send >> nth=1")?;
    app.wait_for("text:/Ask about this…$/")?;
    Ok(())
}

#[test]
fn a_phone_gets_the_phone_form_and_a_wide_window_does_not() -> Result<(), String> {
    let mut phone = start(390.0);
    phone.wait_for("label:Talk")?;
    let mut wide = computer();
    wide.wait_for("label:Send")?;
    assert_eq!(wide.screen().count("label:Talk")?, 0);
    wide.set_viewport(Size::new(Points(390.0), Points(800.0)))?;
    wide.wait_for("label:Talk")?;
    Ok(())
}

#[test]
fn a_tablet_has_controls_for_a_finger_however_wide_it_is() -> Result<(), String> {
    let mut tablet = tablet();
    tablet.wait_for("label:Talk")?;
    tablet.wait_for("text:Use")?;
    assert_eq!(tablet.screen().count("text:Tab")?, 0);
    let bar = "label:Screen: its system is asking";
    assert_eq!(tall(&tablet, bar)?, 34.0);
    assert_eq!(tall(&computer(), bar)?, 28.0);
    Ok(())
}

#[test]
fn it_starts_in_the_dark_and_without_motion() -> Result<(), String> {
    let environment = Environment { color_scheme: ColorScheme::Dark, reduce_motion: true, ..Environment::default() };
    let mut app =
        Headless::start(EngineConfig { environment, ..EngineConfig::new(Root::of::<gannet::Gallery>()) }).unwrap();
    app.wait_for("Add a cache to the tax lookup")?;
    app.press("text:Allow once >> nth=1")?;
    app.wait_for("Allowed once. Installing lru-cache")?;
    Ok(())
}

#[test]
fn a_prediction_shows_in_an_empty_line_and_goes_at_the_first_letter() -> Result<(), String> {
    let mut app = computer();
    let field = "label:Say what you want >> nth=2";
    app.wait_for("text:\u{21e5} Tab")?;
    app.wait_for("text:Add Thursday's times to the README")?;
    app.compose(field, "ni")?;
    app.wait_for_gone("text:\u{21e5} Tab", GONE)?;
    app.compose(field, "")?;
    app.wait_for("text:\u{21e5} Tab")?;
    app.type_text(field, "Add Th")?;
    app.wait_for_gone("text:\u{21e5} Tab", GONE)?;
    app.wait_for_gone("text:Add Thursday's times to the README", GONE)?;
    Ok(())
}

#[test]
fn the_line_keeps_quotes_and_dashes_as_typed() -> Result<(), String> {
    let mut app = computer();
    let curly = "text:/\u{2018}Send\u{2019}|\u{2014} or|or\u{2026}|\u{201c}Stop\u{201d}/";
    app.type_text("label:Say what you want >> nth=0", "close to the 'Send'/'Stop' -- or... \"Stop\"")?;
    assert_eq!(app.screen().count(curly)?, 0);
    Ok(())
}

#[test]
fn the_line_drops_its_placeholder_whatever_is_typed() -> Result<(), String> {
    let asks = "text:/Say what you want\u{2026}$/";
    for keys in [&["# "][..], &["---"], &["shift+enter"]] {
        let mut app = computer();
        let field = "label:Say what you want >> nth=0";
        let shown = app.screen().count(asks)?;
        app.clear(field)?;
        for key in keys {
            if key.contains('+') { app.press_key(key)? } else { app.type_text(field, key)? }
        }
        assert_eq!(app.screen().count(asks)?, shown - 1, "the placeholder stays after {keys:?}");
    }
    Ok(())
}

#[test]
fn on_a_phone_a_button_takes_the_prediction() -> Result<(), String> {
    let mut phone = start(390.0);
    phone.wait_for("text:Use")?;
    assert_eq!(phone.screen().count("text:\u{21e5} Tab")?, 0);
    phone.press("text:Use")?;
    phone.wait_for_gone("text:Use", GONE)?;
    Ok(())
}
