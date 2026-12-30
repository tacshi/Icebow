use std::path::PathBuf;

use crate::*;

#[test]
fn pictures_and_files_pasted_into_the_line_go_with_what_is_said() -> Result<(), String> {
    let bench = Bench::new("paste");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for(PLUS)?;
    let chart = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tide-chart.png")).unwrap();
    let mut shot = nsh_core::PasteEvent::new("");
    shot.files = vec![nsh_core::PastedFile::image(chart.clone())];
    app.paste(LINE, &shot)?;
    app.wait_for("label:Attached: Pasted image.png")?;
    app.paste(LINE, &shot)?;
    app.wait_for("label:Attached: Pasted image 2.png")?;
    app.press("label:Take off Pasted image 2.png")?;
    app.wait_for_gone("label:Attached: Pasted image 2.png", GONE)?;
    let kept = std::fs::read_dir(bench.home.join("pasted")).map_err(|why| why.to_string())?;
    assert_eq!(kept.count(), 1);
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    let mut copied = nsh_core::PasteEvent::new("tide notes.txt");
    copied.uris = vec![file_address(&desk.join("tide notes.txt"))];
    app.paste(LINE, &copied)?;
    app.wait_for("label:Attached: tide notes.txt")?;
    let mut sheet = nsh_core::PasteEvent::new("Low water at 10:31. ");
    sheet.files = vec![nsh_core::PastedFile::image(chart)];
    app.paste(LINE, &sheet)?;
    say(&mut app, "Read what I pasted")?;
    app.wait_for("text:/^Low water at 10:31\\. Read what I pasted/")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Attached Pasted image\\.png and tide notes\\.txt$/")?;
    app.wait_for("id:files-button")?;
    app.press("id:files-button")?;
    app.wait_for("id:files-surface >> label:Attached, 2")?;
    app.press("id:files-surface >> label:Attached, 2")?;
    app.wait_for("id:stage >> id:handed-files")?;
    app.wait_for("id:stage >> label:Picture: Pasted image.png")?;
    app.wait_for("id:stage >> label:Save tide notes.txt")?;
    app.press("id:stage >> label:Look at Pasted image.png")?;
    app.wait_for("id:pictures")?;
    assert_eq!(app.screen().count("text:/^1 of 1$/")?, 0, "one picture over the window is not counted");
    app.press("label:Close")?;
    app.wait_for_gone("id:pictures", GONE)?;
    app.wait_for("id:stage >> label:Save tide notes.txt")?;
    Ok(())
}

#[test]
fn pictures_that_go_with_what_is_said_are_looked_at_one_after_another() -> Result<(), String> {
    let bench = Bench::new("pictures");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    let chart = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tide-chart.png")).unwrap();
    let mut shot = nsh_core::PasteEvent::new("");
    shot.files = vec![nsh_core::PastedFile::image(chart)];
    app.paste(LINE, &shot)?;
    app.wait_for("label:Attached: Pasted image.png")?;
    app.paste(LINE, &shot)?;
    app.wait_for("label:Attached: Pasted image 2.png")?;
    app.press("label:Look at Pasted image 2.png")?;
    app.wait_for("id:pictures")?;
    app.wait_for("text:/^2 of 2$/")?;
    app.wait_for("id:copy-picture")?;
    assert_eq!(app.screen().count("id:quote-picture")?, 0, "a picture still waiting in the Line is not quoted");
    app.press("id:copy-picture")?;
    app.wait_for("label:Copied")?;
    app.wait_for_gone("label:Next picture", GONE)?;
    app.press("label:Previous picture")?;
    app.wait_for("text:/^1 of 2$/")?;
    app.wait_for("label:Copy picture")?;
    app.wait_for_gone("label:Previous picture", GONE)?;
    app.press_key("right")?;
    app.wait_for("text:/^2 of 2$/")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:pictures", GONE)?;
    app.wait_for("label:Attached: Pasted image 2.png")?;
    // Over the window, a press beside the pictures puts them away; the buttons that turn them did not.
    app.press("label:Look at Pasted image.png")?;
    app.wait_for("text:/^1 of 2$/")?;
    app.press_at("id:backdrop", nsh_engine::Point::new(Points(12.0), Points(400.0)))?;
    app.wait_for_gone("id:pictures", GONE)?;
    app.press("label:Look at Pasted image.png")?;
    app.wait_for("text:/^1 of 2$/")?;
    app.press("label:Close")?;
    app.wait_for_gone("id:pictures", GONE)?;
    app.press_keys(&["h", "i"])?;
    app.wait_for("text:/^hi$/")?;
    let mut phone = bench.app(390.0);
    compose(&mut phone)?;
    phone.wait_for("label:Send")?;
    phone.paste(LINE, &shot)?;
    phone.wait_for("label:Attached: Pasted image.png")?;
    phone.press("label:Look at Pasted image.png")?;
    phone.wait_for("id:pictures")?;
    phone.wait_for("id:picture-bar")?;
    assert_eq!(phone.screen().count("text:/^1 of 1$/")?, 0, "one picture full screen is not counted");
    phone.wait_for("id:copy-picture")?;
    phone.wait_for("id:save-picture")?;
    assert_eq!(phone.screen().count("id:quote-picture")?, 0, "a picture still waiting in the Line is not quoted");
    phone.press("id:copy-picture")?;
    phone.wait_for("label:Copied")?;
    phone.press("id:save-picture")?;
    phone.wait_for("label:Saved")?;
    assert!(bench.downloads_dir().join("Pasted image.png").is_file(), "the picture is among the downloads");
    assert_eq!(phone.screen().count("label:Next picture")?, 0, "a phone turns its pictures by a swipe");
    phone.press("label:Close")?;
    phone.wait_for_gone("id:pictures", GONE)?;
    phone.wait_for("label:Attached: Pasted image.png")?;
    // Sliding down on a phone or tablet also closes the full-screen preview.
    phone.press("label:Look at Pasted image.png")?;
    phone.wait_for("id:pictures")?;
    phone.drag(
        "id:picture-page-0",
        nsh_engine::Point::new(Points(0.0), Points(220.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for_gone("id:pictures", GONE)?;
    phone.wait_for("label:Attached: Pasted image.png")?;
    Ok(())
}

#[test]
fn a_picture_the_agent_looks_at_shows_in_its_turn_and_opens_to_be_looked_at() -> Result<(), String> {
    let bench = Bench::new("shot");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Take a screenshot")?;
    app.wait_for("text:/^Looked\\./")?;
    app.wait_for("label:Look at shot.png")?;
    assert_eq!(app.screen().count("text:/^Read shot\\.png$/")?, 0, "the step folds, the picture stays");
    app.press("label:Look at shot.png")?;
    app.wait_for("id:pictures")?;
    app.press("id:copy-picture")?;
    app.wait_for("label:Copied")?;
    assert_eq!(app.screen().count("label:Next picture")?, 0, "one picture has nowhere to turn to");
    app.press("label:Close")?;
    app.wait_for_gone("id:pictures", GONE)?;
    let chart = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tide-chart.png")).unwrap();
    let mut pasted = nsh_core::PasteEvent::new("");
    pasted.files = vec![nsh_core::PastedFile::image(chart)];
    app.paste(LINE, &pasted)?;
    app.wait_for("label:Attached: Pasted image.png")?;
    say(&mut app, "And another screenshot")?;
    app.wait_for("label:Look at shot 2.png")?;
    app.press("label:Look at shot 2.png")?;
    app.wait_for("text:/^3 of 3$/")?;
    app.press("label:Previous picture")?;
    app.wait_for("text:/^2 of 3$/")?;
    app.wait_for("id:pictures >> label:Picture: Pasted image.png")?;
    Ok(())
}

const THE_SHOT: &str = "label:Look at The shot";

#[test]
fn a_picture_in_the_agents_words_sits_under_them_large_enough_to_make_out_and_opens_to_be_looked_at()
-> Result<(), String> {
    let bench = Bench::new("shown");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "show me the picture")?;
    app.wait_for(FOLDED)?;
    app.wait_for(THE_SHOT)?;
    let words = "text:/^Shown\\.$/";
    assert!(top_of(&app, THE_SHOT)? >= bottom_of(&app, words)?, "under its words, not in their line");
    let tall = bottom_of(&app, THE_SHOT)? - top_of(&app, THE_SHOT)?;
    assert!(tall > 100.0, "as tall as a picture is read at, not as a line: {tall}");
    app.press(THE_SHOT)?;
    app.wait_for("id:pictures")?;
    app.wait_for("label:Picture: The shot")?;
    app.press("label:Close")?;
    app.wait_for_gone("id:pictures", GONE)?;
    // One that cannot load is its name, with nothing to look at.
    app.fail_images("*shot.png*")?;
    app.wait_for("text:/^The shot$/")?;
    assert!(!app.screen().enabled(THE_SHOT)?);
    Ok(())
}

#[test]
fn a_picture_in_the_conversation_can_be_quoted_and_reopened_from_what_was_said() -> Result<(), String> {
    let bench = Bench::new("quote-picture");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "show me the picture")?;
    app.wait_for(THE_SHOT)?;
    app.press(THE_SHOT)?;
    app.wait_for("id:pictures")?;
    app.wait_for("id:quote-picture")?;
    app.press("id:quote-picture")?;
    app.wait_for_gone("id:pictures", GONE)?;
    app.wait_for("label:Quoted: the picture The shot")?;
    app.press("label:Ask without this")?;
    app.wait_for_gone("label:Quoted: the picture The shot", GONE)?;
    app.press(THE_SHOT)?;
    app.wait_for("id:quote-picture")?;
    app.press("id:quote-picture")?;
    app.wait_for("label:Quoted: the picture The shot")?;
    app.type_text(LINE, "Why is it red?")?;
    app.press("label:Send")?;
    app.wait_for_gone("label:Quoted: the picture The shot", GONE)?;
    app.wait_for("label:Look at the quoted picture The shot")?;
    app.wait_for("text:/Shown a picture: image\\/png/")?;
    app.press("label:Look at the quoted picture The shot")?;
    app.wait_for("id:pictures")?;
    app.wait_for("label:Picture: The shot")?;
    app.wait_for("id:quote-picture")?;
    app.press("label:Close")?;
    app.wait_for_gone("id:pictures", GONE)?;
    // On a phone, the sheet toolbar offers Quote too.
    let mut phone = bench.app(390.0);
    phone.wait_for("text:/^show me the picture/")?;
    phone.press("text:/^show me the picture/")?;
    phone.wait_for("label:Look at The shot >> nth=0")?;
    phone.press("label:Look at The shot >> nth=0")?;
    phone.wait_for("id:quote-picture")?;
    phone.press("id:quote-picture")?;
    phone.wait_for_gone("id:pictures", GONE)?;
    phone.wait_for("label:Quoted: the picture The shot")?;
    Ok(())
}
