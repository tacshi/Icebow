use super::*;

#[test]
fn settings_change_how_the_app_looks_its_icon_and_what_the_host_is_called() -> Result<(), String> {
    let bench = Bench::new("settings");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Saved to Downloads$/")?;
    assert_eq!(app.screen().count("text:/^Save$/")?, 0, "Save stays hidden until a field is edited");
    app.clear("label:Computer name")?;
    app.type_text("label:Computer name", "The studio Mac")?;
    app.press("text:/^Save$/ >> nth=0")?;
    app.press("text:/^Appearance$/")?;
    app.wait_for("text:/^Light or dark$/")?;
    app.press("text:/^Dark$/")?;
    let kept = || std::fs::read_to_string(bench.home.join("prefs")).unwrap_or_default();
    assert_eq!(kept(), "appearance=dark\nicon=ink\nwelcomed=role,agents,history,permissions,phone\n");
    let icon = if cfg!(any(target_os = "macos", target_os = "ios")) {
        app.wait_for("label:Ink, chosen")?;
        app.press("label:Sea")?;
        app.wait_for("label:Sea, chosen")?;
        assert_eq!(kept(), "appearance=dark\nicon=sea\nwelcomed=role,agents,history,permissions,phone\n");
        "sea"
    } else {
        assert_eq!(app.screen().count("label:Ink, chosen")?, 0);
        "ink"
    };
    app.press("text:/^System$/")?;
    assert_eq!(kept(), format!("appearance=system\nicon={icon}\nwelcomed=role,agents,history,permissions,phone\n"));
    app.press("text:/^About$/")?;
    app.wait_for("text:/^The studio Mac: Alton\u{2019}s host /")?;
    app.press("label:Close Settings")?;
    app.wait_for_gone("text:/^Light or dark$/", GONE)?;
    app.wait_for("Nothing here yet")?;
    Ok(())
}

#[test]
fn on_a_computer_settings_stand_over_the_window_and_their_search_finds_a_part_by_what_it_holds() -> Result<(), String> {
    let bench = Bench::new("settings-over");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Saved to Downloads$/")?;
    let card = app.screen().layout("id:settings")?.ok_or("Settings are not laid out")?.bounds;
    assert!(card.origin.x.0 >= 32.0 && card.size.width.0 <= PANES - 64.0, "Settings fill the window: {card:?}");
    app.wait_for("id:settings >> text:/^Workspace$/")?;
    app.type_text("label:Search settings", "tailscale")?;
    app.wait_for_gone("id:settings >> text:/^Appearance$/", GONE)?;
    app.press("id:settings >> text:/^Network$/")?;
    app.wait_for("text:/^Reachability$/")?;
    app.wait_for("text:/^Through Tailscale$/")?;
    app.wait_for("text:/^Localhost previews$/")?;
    app.wait_for("text:/^Outbound proxy$/")?;
    // Custom proxy expands to edit, collapses to summary + Edit once saved, and reopens on Edit.
    app.press("id:settings-body >> text:/^Custom$/")?;
    app.wait_for("label:Proxy URL")?;
    app.type_text("label:Proxy URL", "http://127.0.0.1:7890")?;
    app.type_text("label:Bypass proxy for", "localhost, .local")?;
    app.press("id:settings-body >> text:/^Save$/")?;
    app.wait_for_gone("label:Proxy URL", GONE)?;
    app.wait_for("text:/Routing through http:\\/\\/127\\.0\\.0\\.1:7890/")?;
    app.press("label:Edit proxy settings")?;
    app.wait_for("label:Proxy URL")?;
    app.press("id:settings-body >> text:/^Cancel$/")?;
    app.wait_for_gone("label:Proxy URL", GONE)?;
    app.clear("label:Search settings")?;
    app.type_text("label:Search settings", "nothing at all")?;
    app.wait_for("Nothing in Settings goes by that.")?;
    app.press_at("id:settings-backdrop", nsh_engine::Point::new(Points(8.0), Points(8.0)))?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    app.wait_for("Nothing here yet")?;
    Ok(())
}

#[test]
fn what_alton_tells_agents_is_changed_or_turned_off_in_settings_and_its_own_words_put_back() -> Result<(), String> {
    let bench = Bench::new("instructions");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    let open = |app: &mut Headless| -> Result<(), String> {
        app.press("label:Settings")?;
        app.press("id:settings >> text:/^Instructions$/")?;
        app.wait_for("text:/^Tidying up after a merge$/")
    };
    open(&mut app)?;
    app.wait_for("text:/^Handing over files$/")?;
    assert_eq!(app.screen().count("label:Handing over files")?, 0, "how Alton works is not changed here");
    assert_eq!(app.screen().count("label:Tidying up after a merge")?, 0, "details start folded");
    assert_eq!(app.screen().count("text:/^Yours$/")?, 0);
    app.press("id:instruction-tidying >> text:/^Tidying up after a merge$/")?;
    app.wait_for("label:Tidying up after a merge")?;
    app.clear("label:Tidying up after a merge")?;
    app.type_text("label:Tidying up after a merge", "Leave every branch as it is.")?;
    app.press("id:instruction-tidying >> text:/^Save$/")?;
    app.wait_for("text:/^Yours$/")?;
    app.type_text("label:Your own words", "Answer in French.")?;
    app.press("text:/^Save$/")?;
    app.wait_until("the words to be kept", GONE, |screen| !screen.enabled("text:/^Cancel$/").unwrap_or(false))?;
    app.press("label:Close Settings")?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    open(&mut app)?;
    app.wait_for("text:/^Yours$/")?;
    let kept =
        |app: &Headless, field: &str| app.screen().input_text(field).map(|text| text.unwrap_or_default().to_owned());
    assert_eq!(kept(&app, "label:Your own words")?, "Answer in French.");
    app.press("id:instruction-tidying >> text:/^Tidying up after a merge$/")?;
    app.wait_for("label:Tidying up after a merge")?;
    assert_eq!(kept(&app, "label:Tidying up after a merge")?, "Leave every branch as it is.");
    app.press("text:/^Use Alton\u{2019}s words$/")?;
    app.wait_for_gone("text:/^Yours$/", GONE)?;
    let back = kept(&app, "label:Tidying up after a merge")?;
    assert!(back.starts_with("After merge"), "{back}");
    // Toggle off and back on with the switch (consistent with Agents).
    app.press("id:instruction-pictures >> label:Use Showing pictures")?;
    app.wait_for("id:instruction-pictures >> text:/^Off$/")?;
    assert_eq!(app.screen().count("label:Showing pictures")?, 0, "a piece turned off stays folded");
    app.press("id:instruction-pictures >> label:Use Showing pictures")?;
    app.wait_for_gone("id:instruction-pictures >> text:/^Off$/", GONE)?;
    // Delete a seed template from its unfolded details, then restore it.
    app.press("id:instruction-pictures >> text:/^Showing pictures$/")?;
    app.wait_for("id:instruction-pictures >> text:/^Delete$/")?;
    app.press("id:instruction-pictures >> text:/^Delete$/")?;
    app.wait_for_gone("id:instruction-pictures", GONE)?;
    app.wait_for("text:/^Restore removed \\(1\\)$/")?;
    app.press("text:/^Restore removed \\(1\\)$/")?;
    app.wait_for("label:Restore Showing pictures")?;
    app.press("label:Restore Showing pictures")?;
    app.wait_for("id:instruction-pictures")?;
    app.wait_for_gone("text:/^Restore removed/", GONE)?;
    let mut phone = bench.app(PHONE);
    phone.wait_for("label:Settings")?;
    phone.press("label:Settings")?;
    phone.press("text:/^Instructions$/")?;
    phone.wait_for("text:/^Tidying up after a merge$/")?;
    assert_eq!(kept(&phone, "label:Your own words")?, "Answer in French.");
    Ok(())
}

#[test]
fn settings_say_what_this_computers_system_allows_its_agents() -> Result<(), String> {
    let bench = Bench::new("permissions");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("text:/^Permissions$/")?;
    app.wait_for("text:/^What agents may do$/")?;
    if cfg!(windows) {
        app.wait_for("text:/^Mouse and keyboard$/")?;
        app.wait_for("Every agent Alton starts on this computer can do these.")?;
        assert_eq!(app.screen().count("text:/^Allowed$/")?, 2);
        assert_eq!(app.screen().count("label:/^Allow /")?, 0);
    } else if cfg!(target_os = "macos") {
        app.wait_for("text:/^Full Disk Access$/")?;
        app.wait_for("text:/^The system asks about every agent Alton starts on this computer/")?;
        let (allowed, asked) = (app.screen().count("text:/^Allowed$/")?, app.screen().count("label:/^Allow /")?);
        assert_eq!(allowed + asked, 3, "{allowed} allowed, {asked} to ask for");
    } else {
        app.wait_for("Alton knows of nothing this computer has to allow first.")?;
    }
    close_settings(&mut app)?;
    app.wait_for_gone("text:/^What agents may do$/", GONE)?;
    Ok(())
}

#[test]
fn the_agent_is_chosen_in_settings_among_those_installed() -> Result<(), String> {
    let bench = Bench::new("agents");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str, found: bool| altond::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found,
        listed: None,
    };
    let _host = altond::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("absent-acp", "Absent", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("text:/^Agents$/")?;
    app.wait_for("label:/^Quill, .*new sessions start with it\\. Selected$/")?;
    app.wait_for("text:/^New sessions on this computer start with it/")?;
    app.wait_for("label:Use in Alton")?;
    app.wait_for("label:/^Absent, Not installed\\. Show its settings$/")?;
    assert_eq!(app.screen().count("text:Choose for me")?, 0);
    assert_eq!(app.screen().count("label:Agent command")?, 0);
    app.press("label:Use in Alton")?;
    app.wait_for("text:/^Hidden from new sessions and the quota bar/")?;
    assert_eq!(app.screen().count("label:/^Quill, .*new sessions start with it/")?, 0);
    app.press("label:Use in Alton")?;
    app.wait_for("text:/^New sessions on this computer start with it/")?;
    app.wait_for("label:/^Quill, .*new sessions start with it\\. Selected$/")?;
    assert_eq!(app.screen().count("label:/^Another agent, /")?, 0);
    app.press("label:Add another agent")?;
    app.wait_for("label:Agent command")?;
    app.wait_for("text:/^Give the command that starts it/")?;
    assert_eq!(app.screen().count("text:/^Make default$/")?, 0, "with no command there is nothing to start");
    app.type_text("label:Agent command", &scripted)?;
    app.press("text:/^Save$/")?;
    app.press("text:/^Make default$/")?;
    app.wait_for("label:/^Another agent, .*scripted_agent.*, new sessions start with it/")?;
    assert_eq!(app.screen().count("label:/^Quill, .*new sessions start with it/")?, 0);
    close_settings(&mut app)?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/Looked\\./ >> nth=0")?;
    Ok(())
}

#[test]
fn escape_closes_settings_rather_than_an_open_quote_and_returns_focus_to_the_quote() -> Result<(), String> {
    let bench = Bench::new("settings-over-quote");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let script = bench.home.join("code/tide-tables/example.sh");
    std::fs::write(&script, "echo first\necho selected\n").unwrap();
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    say(&mut app, &format!("Inspect [example.sh]({}).", file_address(&script)))?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("text:example.sh >> nth=0")?;
    app.press("id:file-view >> text:/selected/")?;
    app.press_keys(&["mod+left", "mod+shift+right"])?;
    app.press("label:Quote this and say something about it")?;
    let quote_field = "label:What you say about the quoted words";
    app.wait_for(quote_field)?;

    // Open Settings while the quote reply card is open and empty, wait past LINGER, then press Escape.
    app.press_key("mod+,")?;
    app.wait_for("id:settings")?;
    app.wait(Duration::from_millis(500))?;
    app.press_key("escape")?;
    app.wait_for_gone("id:settings", GONE)?;
    app.wait_for(quote_field)?;

    // Focus returned to the quote input: typing goes straight into it.
    app.press_keys(&["w", "h", "y"])?;
    assert_eq!(app.screen().input_text(quote_field)?, Some("why"));

    // Open Settings again with text in the quote, then press Escape: Settings closes and the quote stays.
    app.press_key("mod+,")?;
    app.wait_for("id:settings")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:settings", GONE)?;
    app.wait_for(quote_field)?;
    assert_eq!(app.screen().input_text(quote_field)?, Some("why"));

    // Open Command Palette over the quote: Escape closes the palette and returns focus to the quote.
    app.press_key("mod+k")?;
    app.wait_for("id:command-palette")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:command-palette", GONE)?;
    app.wait_for(quote_field)?;
    app.press_keys(&["shift+1"])?;
    assert_eq!(app.screen().input_text(quote_field)?, Some("why!"));

    // Opening Command Palette and blurring its input (clicking a scope tab) still closes on Escape.
    app.press_key("mod+shift+p")?;
    app.wait_for("id:command-palette")?;
    app.press("id:palette-mode >> text:/^Repos$/")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:command-palette", GONE)?;
    app.wait_for(quote_field)?;

    // Stacking Command Palette over Settings over the quote dismisses from top to bottom.
    app.press_key("mod+,")?;
    app.wait_for("id:settings")?;
    app.press_key("mod+k")?;
    app.wait_for("id:command-palette")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:command-palette", GONE)?;
    app.wait_for("id:settings")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:settings", GONE)?;
    app.wait_for(quote_field)?;
    assert_eq!(app.screen().input_text(quote_field)?, Some("why!"));

    app.press("label:Quote it")?;
    app.wait_for("text:/^“echo selected”$/")?;
    app.wait_for("text:/^why!$/")?;
    app.wait_for("id:stage >> id:file-view")?;
    app.press("id:stage >> label:Close file")?;
    app.wait_for_gone("id:file-view", GONE)?;
    Ok(())
}

#[test]
fn pairing_two_computers_while_both_are_on_devices_tab_does_not_freeze_either_ui() -> Result<(), String> {
    let bench_a = Bench::new("pair-a");
    let home_b = std::env::temp_dir().join(format!("mf-app-pair-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home_b);
    std::fs::create_dir_all(&home_b).unwrap();
    std::fs::write(home_b.join("prefs"), "welcomed=role,agents,history,permissions,phone\n").unwrap();

    // Seed differing roles.json on A and B so cross-device SharedConfig LWW sync fires on connect.
    std::fs::write(
        bench_a.home.join("roles.json"),
        r#"{"roles":{"reviewer":{"label":"Mac Reviewer","access":"read_only","context_mode":"diff_and_goal","system_prompt":"Review carefully.","default_ask":"Review."}},"sync":{"reviewer":{"updated_ms":1700000001000}}}"#,
    )
    .unwrap();
    std::fs::write(
        home_b.join("roles.json"),
        r#"{"roles":{"reviewer":{"label":"PC Reviewer","access":"read_only","context_mode":"diff_and_goal","system_prompt":"Review fast.","default_ask":"Review."},"debugger":{"label":"Debugger","access":"read_only","context_mode":"diff_and_goal","system_prompt":"Debug.","default_ask":"Debug."}},"sync":{"reviewer":{"updated_ms":1700000002000},"debugger":{"updated_ms":1700000002000}}}"#,
    )
    .unwrap();

    let agent = Some(vec![built("examples/scripted_agent").to_string_lossy().into_owned()]);
    let host_a = altond::start(Config {
        home: bench_a.home.clone(),
        pace: Duration::from_millis(5),
        agent: agent.clone(),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let host_b = altond::start(Config {
        home: home_b.clone(),
        pace: Duration::from_millis(5),
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();

    // Add a project on each host so both have populated state.
    bench_a.project("alpha-repo");
    let proj_b = home_b.join("code").join("beta-repo");
    std::fs::create_dir_all(proj_b.join(".git")).unwrap();
    let path_b = proj_b.to_string_lossy().into_owned();
    assert!((0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        alton_client::ask_once(&home_b, alton_proto::Call::AddProject { path: path_b.clone() }).is_ok()
    }));

    unsafe { std::env::set_var("ALTON_HOME", &bench_a.home) };
    let mut app_a = bench_a.mac(PANES);
    app_a.wait_for("text:/^alpha-repo$/")?;
    say(&mut app_a, "Hello from A")?;
    app_a.wait_for("text:/^Done$/")?;
    app_a.press("label:Settings")?;
    app_a.wait_for("id:settings >> text:/^Devices$/")?;
    app_a.press("id:settings >> text:/^Devices$/")?;
    app_a.wait_for("text:/^Phones and other devices$/")?;
    app_a.press("text:/^Add a device/")?;
    app_a.wait_for("id:pairing-digits")?;

    // Extract the actual 8 digits shown on app_a's screen.
    let digits: String = app_a
        .screen()
        .texts()
        .into_iter()
        .find_map(|t| {
            let d: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
            (d.len() == 8 && t.trim().len() <= 10).then_some(d)
        })
        .ok_or("could not find 8-digit pairing code")?;

    // Open Add a computer on app_a too, so we verify that peer arrival does NOT tear down the
    // Devices tab body and reset local UI state while both computers are on Devices.
    app_a.press("text:/^Add a computer/")?;
    app_a.wait_for("label:Pairing code")?;

    unsafe { std::env::set_var("ALTON_HOME", &home_b) };
    let mut app_b = bench_a.mac(PANES);
    app_b.wait_for("text:/^beta-repo$/")?;
    say(&mut app_b, "Hello from B")?;
    app_b.wait_for("text:/^Done$/")?;
    app_b.press("label:Settings")?;
    app_b.wait_for("id:settings >> text:/^Devices$/")?;
    app_b.press("id:settings >> text:/^Devices$/")?;
    app_b.wait_for("text:/^Add a computer/")?;
    app_b.press("text:/^Add a computer/")?;
    app_b.wait_for("label:Pairing code")?;

    // Type the 8 digits into app_b's UI (triggers on_complete -> desk.add).
    app_b.type_text("label:Pairing code", &digits)?;

    // Tick BOTH app_a and app_b concurrently every 50ms while pairing proceeds.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut b_closed = false;
    while std::time::Instant::now() < deadline {
        app_a.wait(Duration::from_millis(50))?;
        app_b.wait(Duration::from_millis(50))?;
        if !b_closed && app_b.screen().count("id:settings")? == 0 {
            b_closed = true;
        }
        if b_closed && app_a.screen().count("text:/^Here now/")? > 0 {
            break;
        }
    }
    assert!(b_closed, "app_b never closed Settings");

    // Verify app_a stayed responsive, kept its Devices tab mounted without resetting add_computer,
    // and shows the bidirectional peer status reactively.
    app_a.wait_for("text:/^Here now/")?;
    assert_eq!(
        app_a.screen().count("label:Pairing code")?,
        1,
        "peer arrival must not tear down and reset the Devices tab"
    );
    app_a.press("id:settings >> text:/^Appearance$/")?;
    app_a.wait_for("text:/^Light or dark$/")?;
    app_a.press("label:Close Settings")?;
    app_a.wait_for_gone("id:settings", GONE)?;

    // Reopen Settings -> Devices on app_b and check responsiveness
    app_b.press("label:Settings")?;
    app_b.wait_for("id:settings >> text:/^Devices$/")?;
    app_b.press("id:settings >> text:/^Devices$/")?;
    app_b.wait_for("text:/^Here now/")?;
    app_b.press("id:settings >> text:/^Appearance$/")?;
    app_b.wait_for("text:/^Light or dark$/")?;
    app_b.press("label:Close Settings")?;
    app_b.wait_for_gone("id:settings", GONE)?;

    drop(app_b);
    drop(app_a);
    drop(host_b);
    drop(host_a);
    let _ = std::fs::remove_dir_all(&home_b);
    Ok(())
}

#[test]
fn role_model_picker_appears_when_provider_pinned_and_hides_on_auto() -> Result<(), String> {
    let bench = Bench::new("roles-model-ui");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let _host = altond::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![altond::KnownAgent {
            id: "quill-acp".into(),
            name: "Quill".into(),
            command: vec![scripted],
            found: true,
            listed: None,
        }],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    // Run one quick turn so Quill caches its advertised Model options (Default, Large).
    say(&mut app, "Hello")?;
    app.wait_for("text:/Looked\\./ >> nth=0")?;

    app.press("label:Settings")?;
    app.wait_for("id:settings >> text:/^Roles$/")?;
    app.press("id:settings >> text:/^Roles$/")?;
    app.wait_for("id:settings-role-brainstormer")?;

    // Expand @brainstormer: starts on Auto, so Model and Effort rows must stay hidden.
    app.press("id:settings-role-brainstormer")?;
    app.wait_for("text:/^Provider$/")?;
    assert_eq!(app.screen().count("text:/^Model$/")?, 0);
    assert_eq!(app.screen().count("text:/^Effort$/")?, 0);

    // Pin Provider to Quill: Model picker appears, Effort stays hidden (Quill has no effort option).
    app.press("id:settings >> label:/^Provider:/ >> nth=0")?;
    app.wait_for("text:/^Quill$/")?;
    app.press("text:/^Quill$/")?;
    app.wait_for("text:/^Model$/")?;
    assert_eq!(app.screen().count("text:/^Effort$/")?, 0);

    // Choose Model = Large and verify summary reflects it.
    app.press("id:settings >> label:/^Model:/ >> nth=0")?;
    app.wait_for("text:/^Large$/")?;
    app.press("text:/^Large$/")?;
    app.wait_for("text:/^Quill \u{00b7} Large \u{00b7} Read-only$/")?;

    // Switching Provider back to Auto clears Model and hides the Model row again.
    app.press("id:settings >> label:/^Provider:/ >> nth=0")?;
    app.wait_for("text:/^Auto \\(another agent\\)$/")?;
    app.press("text:/^Auto \\(another agent\\)$/")?;
    app.wait_for_gone("text:/^Model$/", GONE)?;
    app.wait_for("text:/^Auto \u{00b7} Read-only$/")?;
    Ok(())
}

#[test]
fn role_advanced_disclosure_explains_starting_context_and_workspace_drift() -> Result<(), String> {
    let bench = Bench::new("roles-advanced-ui");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    app.press("label:Settings")?;
    app.wait_for("id:settings >> text:/^Roles$/")?;
    app.press("id:settings >> text:/^Roles$/")?;
    app.wait_for("id:settings-role-reviewer")?;

    // Expand @reviewer: grouped basics and collapsed Advanced summary are visible; Advanced controls stay hidden.
    app.press("id:settings-role-reviewer")?;
    app.wait_for("text:/^Auto-triggers$/")?;
    app.wait_for("text:/^Instructions$/")?;
    app.wait_for("id:settings-role-advanced-reviewer")?;
    app.wait_for("text:/^Read-only \u{00b7} Diff & goal$/")?;
    assert_eq!(app.screen().count("text:/^Starting context$/")?, 0);
    assert_eq!(app.screen().count("text:/^Default prompt$/")?, 0);

    // Open Advanced: Starting context shows an inline explanation for Diff & goal, plus Permissions and Default prompt.
    app.press("id:settings-role-advanced-reviewer")?;
    app.wait_for("text:/^Starting context$/")?;
    app.wait_for("text:/Sends your goal, current git diff, and untracked files/")?;
    app.wait_for("text:/^Permissions$/")?;
    app.wait_for("text:/Sent when you type @reviewer with no extra message\\./")?;

    // Changing Starting context updates the inline explanation.
    app.press("id:settings >> label:/^Starting context:/ >> nth=0")?;
    app.wait_for("text:/^Recent chat$/")?;
    app.press("text:/^Recent chat$/")?;
    app.wait_for("text:/Sends a short recap of recent messages from the main session\\./")?;

    // Switching Permissions to Workspace on the built-in read-only prompt surfaces the drift note.
    app.press("id:settings >> text:/^Workspace$/")?;
    app.wait_for(
        "text:/Permissions are set to Workspace, but these instructions still tell the role to stay read-only\\./",
    )?;

    // Collapsing Advanced reflects the updated values in its summary.
    app.press("id:settings-role-advanced-reviewer")?;
    app.wait_for_gone("text:/^Starting context$/", GONE)?;
    app.wait_for("text:/^Workspace \u{00b7} Recent chat$/")?;
    Ok(())
}

#[test]
fn command_palette_scrolls_to_keep_keyboard_selection_in_view() -> Result<(), String> {
    let bench = Bench::new("palette-scroll");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;

    app.press_key("mod+shift+p")?;
    app.wait_for("id:command-palette")?;
    app.wait_for("id:command-palette >> text:/^New session$/")?;

    // Commands mode lists all commands uncapped (11 without GitHub or 12 with GitHub), overflowing the 420pt viewport.
    let list_bounds = app.screen().layout("id:palette-list")?.ok_or("palette list missing")?.bounds;
    let list_top = list_bounds.origin.y.0;
    let list_bottom = list_top + list_bounds.size.height.0;
    let assert_fully_in_view = |app: &Headless, sel: &str, label: &str| -> Result<(), String> {
        let layout = app.screen().layout(sel)?.ok_or_else(|| format!("{label} missing"))?;
        let top = layout.bounds.origin.y.0;
        let bottom = top + layout.bounds.size.height.0;
        assert!(
            !layout.clipped && top >= list_top - 0.5 && bottom <= list_bottom + 0.5,
            "{label} should be fully inside palette viewport [{list_top}, {list_bottom}]: {layout:?}"
        );
        Ok(())
    };

    let mut total_rows = 0_usize;
    while app.screen().count(&format!("id:palette-row-{total_rows}"))? > 0 {
        total_rows += 1;
    }
    assert!(total_rows >= 11, "expected all commands uncapped in Commands mode, got {total_rows}");
    let last_index = total_rows - 1;
    let last_sel = format!("id:palette-row-{last_index}");

    let initial_last = app.screen().layout(&last_sel)?.ok_or("last row missing")?;
    assert!(initial_last.clipped, "last row should start clipped below the palette viewport: {initial_last:?}");

    // ArrowDown through every command to the last row.
    for _ in 0..last_index {
        app.press_key("down")?;
    }
    assert_fully_in_view(&app, &last_sel, "last command after ArrowDown")?;

    // ArrowDown one more time wraps back to index 0 and scrolls back to the top (Commands header + first row visible).
    app.press_key("down")?;
    assert_fully_in_view(&app, "id:palette-list >> text:/^Commands$/", "Commands header after wrap to top")?;
    assert_fully_in_view(&app, "id:palette-row-0", "first row after wrap to top")?;

    // ArrowUp from index 0 wraps to the last row and scrolls to the bottom.
    app.press_key("up")?;
    assert_fully_in_view(&app, &last_sel, "last command after ArrowUp wrap")?;

    // Filtering resets the scroll position to the top so matching commands are visible.
    app.type_text("id:palette-input", "new")?;
    assert_fully_in_view(&app, "id:palette-row-0", "first matching row after typing a query")?;

    Ok(())
}

#[test]
fn command_palette_surfaces_repos_switches_scopes_with_tab_and_runs_cmd_1_to_4() -> Result<(), String> {
    let bench = Bench::new("palette-repos");
    let _host = bench.host(5);
    for name in ["Alton", "Soflover", "mPDF", "Leaflet", "Harbor", "Beacon"] {
        bench.project(name);
    }
    let mut app = bench.mac(PANES);
    app.wait_for("text:/^Alton$/")?;

    // Create 5 sessions so All mode has more than the 4-session empty-state preview cap.
    for n in 1..=5 {
        say(&mut app, &format!("Task {n}"))?;
        app.wait_until(&format!("session w{n} started"), Duration::from_secs(10), move |s| {
            s.selected(&format!("id:session-w{n}")).unwrap_or(false)
        })?;
        app.wait_for(&format!("text:/^Task {n}$/"))?;
        if n < 5 {
            app.press_key("mod+n")?;
        }
    }

    // Opening ⌘K lands in All with top 4 sessions + top 4 repos all visible above the fold.
    app.press_key("mod+k")?;
    app.wait_for("id:command-palette")?;
    app.wait_for("id:palette-list >> text:/^Sessions$/")?;
    app.wait_for("id:palette-list >> text:/^New session in$/")?;
    app.wait_for("id:palette-all-repos")?;
    assert_eq!(app.screen().count("id:palette-row-7")?, 1, "expected 4 sessions + 4 repos in All view");
    assert_eq!(app.screen().count("id:palette-row-8")?, 0, "All empty view should cap to 4 sessions + 4 repos");

    let list_bounds = app.screen().layout("id:palette-list")?.ok_or("palette list missing")?.bounds;
    let list_top = list_bounds.origin.y.0;
    let list_bottom = list_top + list_bounds.size.height.0;
    for (sel, name) in [
        ("id:palette-list >> text:/^New session in$/", "New session in header"),
        ("id:palette-row-4", "first repo row"),
        ("id:palette-row-7", "fourth repo row"),
    ] {
        let layout = app.screen().layout(sel)?.ok_or_else(|| format!("{name} missing"))?;
        let top = layout.bounds.origin.y.0;
        let bottom = top + layout.bounds.size.height.0;
        assert!(
            !layout.clipped && top >= list_top - 0.5 && bottom <= list_bottom + 0.5,
            "{name} should be visible above the fold inside [{list_top}, {list_bottom}]: {layout:?}"
        );
    }

    // Tab switches to Repos scope with every repo uncapped (all 6).
    app.press_key("tab")?;
    app.wait_for_gone("id:palette-list >> text:/^Sessions$/", GONE)?;
    assert_eq!(app.screen().count("id:palette-row-5")?, 1, "Repos mode should list all 6 repos uncapped");
    assert_eq!(app.screen().count("id:palette-row-6")?, 0);

    // Tab again switches to Commands scope, where ⌘1–⌘4 do not hijack command shortcuts.
    app.press_key("tab")?;
    app.wait_for("id:palette-list >> text:/^Commands$/")?;
    app.press_key("mod+1")?;
    assert_eq!(app.screen().count("id:command-palette")?, 1, "⌘1 should not fire in Commands scope");

    // Shift+Tab returns to Repos scope, and ⌘2 starts a fresh session in the second repo.
    app.press_key("shift+tab")?;
    app.wait_for("id:palette-list >> text:/^New session in$/")?;
    app.press_key("mod+2")?;
    app.wait_for_gone("id:command-palette", GONE)?;

    // Back on the Start page (which also binds ⌘1), ⌘K -> ⌘1 runs the palette's first session row.
    app.press_key("mod+k")?;
    app.wait_for("id:command-palette")?;
    app.wait_for("id:palette-list >> text:/^Sessions$/")?;
    app.press_key("mod+1")?;
    app.wait_for_gone("id:command-palette", GONE)?;
    app.wait_for("text:/^Task 5$/")?;

    // Clicking the "All 6 · Tab" header cue jumps straight to the full Repos scope.
    app.press_key("mod+k")?;
    app.wait_for("id:palette-all-repos")?;
    app.press("id:palette-all-repos")?;
    app.wait_for_gone("id:palette-list >> text:/^Sessions$/", GONE)?;
    assert_eq!(app.screen().count("id:palette-row-5")?, 1);
    app.press_key("escape")?;
    app.wait_for_gone("id:command-palette", GONE)?;

    Ok(())
}
