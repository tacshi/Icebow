use super::*;

#[test]
fn an_at_offers_the_files_where_it_works_and_taking_one_names_it_in_what_is_said() -> Result<(), String> {
    let bench = Bench::new("at-files");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tides");
    let folder = bench.home.join("code").join("tides");
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join("src/moon.rs"), "fn moon() {}\n").unwrap();
    app.wait_for("label:Work in tides")?;
    app.press("label:Work in tides")?;
    app.wait_for(NEW_FROM_MAIN)?;
    app.type_text(LINE, "Read @mo")?;
    app.wait_for("label:Point at moon.rs")?;
    app.press("label:Point at moon.rs")?;
    app.wait_for_gone("label:Point at moon.rs", GONE)?;
    app.wait_for("label:File src/moon.rs")?;
    app.press("label:Send")?;
    app.wait_for(FOLDED)?;
    app.wait_for("text:/^Read moon\\.rs$/")?;
    app.wait_for("label:File src/moon.rs")?;
    Ok(())
}

#[test]
fn another_session_is_pointed_at_by_typing_an_at() -> Result<(), String> {
    let bench = Bench::new("point");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Chart the tides for Whitby")?;
    app.wait_for("text:/^Looked\\./")?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    app.type_text(LINE, "Do the same for Staithes @Ch")?;
    app.wait_for("label:Point at Chart the tides for Whitby")?;
    app.press("label:Point at Chart the tides for Whitby")?;
    let chip = "label:Session w1: Chart the tides for Whitby";
    app.wait_for(chip)?;
    assert_eq!(app.screen().count("label:Point at Chart the tides for Whitby")?, 0);
    app.press("label:Send")?;
    app.wait_for(FOLDED)?;
    app.wait_for(chip)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Read README.md$/")?;
    assert_eq!(app.screen().count("text:/@Ch/")?, 0);
    app.type_text(LINE, "@")?;
    app.wait_for("label:Point at Chart the tides for Whitby")?;
    assert_eq!(app.screen().count("label:Point at Do the same for Staithes")?, 0);
    app.press(&format!("{chip} >> nth=0"))?;
    app.wait_for("id:stage-session-swap")?;
    app.wait_for("text:/^You said: Chart the tides for Whitby/")?;
    Ok(())
}

#[test]
fn an_at_lists_the_session_begun_last_first_whichever_changed_since() -> Result<(), String> {
    let bench = Bench::new("at-order");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The older one")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("label:New session")?;
    say(&mut app, "The newer one")?;
    app.wait_for("id:inbox >> The newer one")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("id:inbox >> The older one")?;
    say(&mut app, "Once more")?;
    app.wait_for("text:/Gannet heard: “Once more”/")?;
    app.press("label:New session")?;
    app.type_text(LINE, "@")?;
    let (newer, older) = ("label:Point at The newer one", "label:Point at The older one");
    app.wait_for(newer)?;
    app.wait_for(older)?;
    assert!(
        top_of(&app, newer)? < top_of(&app, older)?,
        "the older session stays under the newer one though it changed last"
    );
    Ok(())
}
