use crate::*;

#[test]
fn an_at_offers_the_files_where_it_works_and_taking_one_names_it_in_what_is_said() -> Result<(), String> {
    let bench = Bench::new("at-files");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    let folder = bench.home.join("code").join("tides");
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join("src/moon.rs"), "fn moon() {}\n").unwrap();
    bench.repository("tides");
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
    let s1 = bench.session_id(1);
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    app.type_text(LINE, &format!("Do the same for Staithes @{}", s1.0))?;
    let point_s1 = format!("label:Point at {}", s1.0);
    app.wait_for(&point_s1)?;
    app.press(&point_s1)?;
    let chip = format!("label:Session {}: Chart the tides for Whitby", s1.0);
    app.wait_for(&chip)?;
    assert_eq!(app.screen().count(&point_s1)?, 0);
    app.press("label:Send")?;
    app.wait_for(FOLDED)?;
    app.wait_for(&chip)?;
    let s2 = bench.session_id_by_title(&format!("Do the same for Staithes {}", s1.0));
    let point_s2 = format!("label:Point at {}", s2.0);
    app.press(FOLDED)?;
    app.wait_for("text:/^README\\.md$/")?;
    app.wait_for("text:/^Run ls$/")?;
    assert_eq!(app.screen().count(&format!("text:/@{}/", s1.0))?, 0);
    app.type_text(LINE, "@")?;
    app.wait_for(&point_s1)?;
    assert_eq!(app.screen().count(&point_s2)?, 0);
    app.press(&format!("{chip} >> nth=0"))?;
    app.wait_for("id:stage-session-swap")?;
    app.wait_for("text:/^You said: Chart the tides for Whitby/")?;
    Ok(())
}

#[test]
fn a_session_is_named_in_what_is_said_about_quoted_words() -> Result<(), String> {
    let bench = Bench::new("point-in-quote");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let script = bench.home.join("code/tide-tables/example.sh");
    std::fs::write(&script, "echo first\necho selected\n").unwrap();
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    say(&mut app, "Chart the tides for Whitby")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    let s1 = bench.session_id(1);
    app.press("label:New session")?;
    say(&mut app, &format!("Inspect [example.sh]({}).", file_address(&script)))?;
    app.wait_for("text:example.sh >> nth=0")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("text:example.sh >> nth=0")?;
    app.press("id:file-view >> text:/selected/")?;
    app.press_keys(&["mod+left", "mod+shift+right"])?;
    app.press("label:Quote this and say something about it")?;

    // Typing `w-` offers the session as the Line does, and a return picks it rather than quoting.
    let reply = "label:What you say about the quoted words";
    let offer = format!("label:Point at {}", s1.0);
    let chip = format!("label:Session {}: Chart the tides for Whitby", s1.0);
    app.wait_for(reply)?;
    app.type_text(reply, "As in w-")?;
    app.wait_for(&offer)?;
    app.press_key("enter")?;
    app.wait_for(&chip)?;
    app.wait_for_gone(&offer, GONE)?;
    app.press_key("enter")?;
    app.wait_for_gone(reply, GONE)?;
    app.wait_for("text:/^“echo selected”$/")?;
    app.wait_for(&format!("text:/^As in {}$/", s1.0))?;

    // Sent, it is a chip under the quoted words, and the agent is told what the session is about.
    app.press("id:stage >> label:Close file")?;
    app.wait_for_gone("id:file-view", GONE)?;
    app.press("label:Send")?;
    app.wait_for("text:/The person points at another piece of their work in Icebow/")?;
    app.press(&format!("{chip} >> nth=0"))?;
    app.wait_for("id:stage-session-swap")?;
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
    let s1 = bench.session_id_by_title("The older one");
    app.press("label:New session")?;
    say(&mut app, "The newer one")?;
    app.wait_for("id:inbox >> The newer one")?;
    app.wait_for("text:/^Nothing was done/")?;
    let s2 = bench.session_id_by_title("The newer one");
    app.press("id:inbox >> The older one")?;
    say(&mut app, "Once more")?;
    app.wait_for("text:/Icebow heard: “Once more”/")?;
    app.press("label:New session")?;
    app.type_text(LINE, "@")?;
    let newer = format!("label:Point at {}", s2.0);
    let older = format!("label:Point at {}", s1.0);
    app.wait_for(&newer)?;
    app.wait_for(&older)?;
    assert!(
        top_of(&app, &newer)? < top_of(&app, &older)?,
        "the older session stays under the newer one though it changed last"
    );
    Ok(())
}

#[test]
fn an_at_offers_the_current_provider_even_with_three_providers_files_and_sessions() -> Result<(), String> {
    let bench = Bench::new("at-current-provider");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str, with_effort: bool| icebowd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: if with_effort { vec![scripted.clone(), "--effort".into()] } else { vec![scripted.clone()] },
        found: true,
        listed: None,
    };
    let _host = icebowd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![
            known("agy", "Antigravity", true),
            known("codex-acp", "Codex", false),
            known("opencode", "OpenCode", false),
        ],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tides");
    let folder = bench.home.join("code").join("tides");
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join("DESIGN.md"), "# Design\n").unwrap();
    std::fs::write(folder.join("src/stage.rs"), "fn stage() {}\n").unwrap();
    app.wait_for("label:Work in tides")?;
    app.press("label:Work in tides")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "First session")?;
    app.wait_for(FOLDED)?;
    let s1 = bench.session_id_by_title("First session");
    app.press("label:New session")?;
    app.wait_for("label:Work in tides")?;
    app.press("label:Work in tides")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Second session")?;
    app.wait_for(FOLDED)?;

    // With 3 enabled providers, files, and another session, typing `@` must still offer the
    // current Main provider (`@antigravity`) so the user can consult it with another model/effort.
    app.type_text(LINE, "@")?;
    app.wait_for("label:Point at @codex")?;
    app.wait_for("label:Point at @opencode")?;
    app.wait_for("label:Point at @antigravity")?;
    app.wait_for(&format!("label:Point at {}", s1.0))?;

    // Selecting the current provider opens the inline sidecar route bar showing its default effort,
    // lets the user pick a different effort (`Low`), and applies that effort to the sidecar turn.
    app.press("label:Point at @antigravity")?;
    app.wait_for("id:sidecar-route-pill")?;
    app.wait_for("id:sidecar-model-chip >> text:/High/")?;
    app.press("id:sidecar-model-chip")?;
    app.wait_for("id:sidecar-model-picker")?;
    app.press("id:sidecar-model-picker >> label:Low")?;
    app.wait_for("id:sidecar-model-chip >> text:/Low/")?;
    app.press_key("Escape")?;
    app.wait_for_gone("id:sidecar-model-picker", GONE)?;
    app.type_text(LINE, "Check with low effort")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/Set to: model default, mode ask, effort low\\./")?;

    // The bound sidecar is reachable from both the footer shortcut chip and the Results tray
    // without scrolling back to its inline card in the chat stream.
    app.wait_for("id:sidecar-shortcut-chip >> text:/@antigravity/")?;
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for_gone("id:stage-session-body", GONE)?;

    // One tap on the footer chip reopens the sidecar in Right Stage.
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for("id:stage-session-body")?;

    // Close again, then reopen from the Results popover.
    app.press("id:sidecar-shortcut-chip")?;
    app.wait_for_gone("id:stage-session-body", GONE)?;
    app.wait_for("id:open-results")?;
    app.press("id:open-results")?;
    app.wait_for("id:results >> text:/@antigravity/")?;
    app.press("id:results >> text:/@antigravity/")?;
    app.wait_for("id:stage-session-body")?;
    Ok(())
}

#[test]
fn a_provider_named_first_is_offered_its_own_commands_and_runs_the_one_chosen() -> Result<(), String> {
    let bench = Bench::new("at-provider-command");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str| icebowd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found: true,
        listed: None,
    };
    let _host = icebowd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("agy", "Antigravity"), known("codex-acp", "Codex")],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;

    // Codex has run no session yet, and is offered what it said it can do.
    app.type_text(LINE, "@codex /")?;
    app.wait_for("id:sidecar-route-pill")?;
    app.wait_for("label:Use /review")?;
    app.wait_for("label:Use /compact")?;
    assert_eq!(app.screen().count("label:Use /btw")?, 0, "Icebow's own commands are for the open session");
    assert_eq!(app.screen().count("id:offer-pin-review")?, 0, "a pinned command is said to the open session");

    app.type_text(LINE, "re")?;
    app.wait_for_gone("label:Use /compact", GONE)?;
    app.press_key("return")?;
    app.wait_for_gone("label:Use /review", GONE)?;
    app.wait_for("id:sidecar-route-pill")?;
    app.type_text(LINE, "echo prompt")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/^\\/review echo prompt$/ >> nth=1")?;
    assert_eq!(app.screen().count("id:stage-session-body >> text:/User request/")?, 0, "it is said alone");

    // Picked rather than typed, the provider stays the chip it is as its command is picked.
    app.type_text(LINE, "@co")?;
    app.press("label:Point at @codex")?;
    app.type_text(LINE, "/re")?;
    app.press("label:Use /review")?;
    app.wait_for_gone("label:Use /review", GONE)?;
    app.wait_for("id:sidecar-route-pill")?;
    app.type_text(LINE, "echo prompt twice")?;
    app.press("label:Send")?;
    app.wait_for("id:stage-session-body >> text:/^\\/review echo prompt twice$/ >> nth=1")?;
    Ok(())
}
