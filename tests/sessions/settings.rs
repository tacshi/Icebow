use super::*;

#[test]
fn settings_change_how_the_app_looks_its_icon_and_what_the_host_is_called() -> Result<(), String> {
    let bench = Bench::new("settings");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Downloads$/")?;
    assert_eq!(app.screen().count("text:/^Save$/")?, 0, "Save stays hidden until a field is edited");
    app.clear("label:Computer name")?;
    app.type_text("label:Computer name", "The studio Mac")?;
    app.press("text:/^Save$/ >> nth=0")?;
    app.press("text:/^Appearance$/")?;
    app.wait_for("text:/^Light or dark$/")?;
    app.press("text:/^Dark$/")?;
    let kept = || std::fs::read_to_string(bench.home.join("prefs")).unwrap_or_default();
    assert_eq!(kept(), "appearance=dark\nicon=midnight\nwelcomed=role,agents,history,permissions,phone\n");
    let icon = if cfg!(any(target_os = "macos", target_os = "ios")) {
        app.wait_for("label:Midnight, chosen")?;
        app.press("label:Frost")?;
        app.wait_for("label:Frost, chosen")?;
        assert_eq!(kept(), "appearance=dark\nicon=frost\nwelcomed=role,agents,history,permissions,phone\n");
        "frost"
    } else {
        assert_eq!(app.screen().count("label:Midnight, chosen")?, 0);
        "midnight"
    };
    app.press("text:/^System$/")?;
    assert_eq!(kept(), format!("appearance=system\nicon={icon}\nwelcomed=role,agents,history,permissions,phone\n"));
    app.press("text:/^About$/")?;
    app.wait_for("text:/^The studio Mac: Icebow\u{2019}s host /")?;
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
    app.wait_for("text:/^Downloads$/")?;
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
fn what_icebow_tells_agents_is_changed_or_turned_off_in_settings_and_its_own_words_put_back() -> Result<(), String> {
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
    assert_eq!(app.screen().count("label:Handing over files")?, 0, "how Icebow works is not changed here");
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
    app.press("text:/^Use Icebow\u{2019}s words$/")?;
    app.wait_for_gone("text:/^Yours$/", GONE)?;
    let back = kept(&app, "label:Tidying up after a merge")?;
    assert!(back.starts_with("If this session uses an Icebow worktree"), "{back}");
    // Toggle off and back on with the switch (consistent with Agents). The row drops out of the
    // total word budget rather than rendering an "Off" pill.
    let budget = |screen: &nsh_testing::Screen| -> Option<usize> {
        let mut out = None;
        for line in screen.texts() {
            if let Some((_, rest)) = line.split_once("up to ")
                && let Some((num, _)) = rest.split_once(" words")
                && let Ok(n) = num.parse::<usize>()
            {
                out = Some(n);
            }
        }
        out
    };
    let before = budget(app.screen()).expect("instruction word budget shown");
    app.press("id:instruction-tools >> label:Use Icebow\u{2019}s tools")?;
    app.wait_until("instruction budget drops", GONE, |screen| budget(screen).is_some_and(|n| n < before))?;
    assert_eq!(app.screen().count("label:Icebow\u{2019}s tools")?, 0, "a piece turned off stays folded");
    app.press("id:instruction-tools >> label:Use Icebow\u{2019}s tools")?;
    app.wait_until("instruction budget restores", GONE, |screen| budget(screen) == Some(before))?;
    // Delete a seed template from its unfolded details, then restore it.
    app.press("id:instruction-tools >> text:/^Icebow\u{2019}s tools$/")?;
    app.wait_for("id:instruction-tools >> text:/^Delete$/")?;
    app.press("id:instruction-tools >> text:/^Delete$/")?;
    app.wait_for_gone("id:instruction-tools", GONE)?;
    app.wait_for("text:/^Restore removed \\(1\\)$/")?;
    app.press("text:/^Restore removed \\(1\\)$/")?;
    app.wait_for("label:Restore Icebow\u{2019}s tools")?;
    app.press("label:Restore Icebow\u{2019}s tools")?;
    app.wait_for("id:instruction-tools")?;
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
        app.wait_for("text:/^Admin & UAC prompts$/")?;
        app.wait_for("These apply to every agent on this computer.")?;
        let (allowed, asked) = (app.screen().count("text:/^Allowed$/")?, app.screen().count("label:/^Allow /")?);
        assert_eq!(allowed + asked, 3, "{allowed} allowed, {asked} to ask for");
    } else if cfg!(target_os = "macos") {
        app.wait_for("text:/^Full Disk Access$/")?;
        app.wait_for("text:/^These apply to every agent on this computer/")?;
        let (allowed, asked) = (app.screen().count("text:/^Allowed$/")?, app.screen().count("label:/^Allow /")?);
        assert_eq!(allowed + asked, 3, "{allowed} allowed, {asked} to ask for");
    } else {
        app.wait_for("Nothing to allow on this computer.")?;
    }
    close_settings(&mut app)?;
    app.wait_for_gone("text:/^What agents may do$/", GONE)?;
    Ok(())
}

#[test]
fn the_agent_is_chosen_in_settings_among_those_installed() -> Result<(), String> {
    let bench = Bench::new("agents");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str, found: bool| icebowd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found,
        listed: None,
    };
    let _host = icebowd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("absent-acp", "Absent", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("text:/^Agents$/")?;
    app.wait_for("label:/^Quill, .*new sessions start with it\\. Selected$/")?;
    app.wait_for("text:/^New sessions on this computer start with it/")?;
    app.wait_for("label:Use in Icebow")?;
    app.wait_for("label:/^Absent, Not installed\\. Show its settings$/")?;
    assert_eq!(app.screen().count("text:Choose for me")?, 0);
    assert_eq!(app.screen().count("label:Agent command")?, 0);
    app.press("label:Use in Icebow")?;
    app.wait_for("text:/^Hidden from new sessions and the quota bar/")?;
    assert_eq!(app.screen().count("label:/^Quill, .*new sessions start with it/")?, 0);
    app.press("label:Use in Icebow")?;
    app.wait_for("text:/^New sessions on this computer start with it/")?;
    app.wait_for("label:/^Quill, .*new sessions start with it\\. Selected$/")?;
    assert_eq!(app.screen().count("label:/^Another agent, /")?, 0);
    app.press("label:Add another agent")?;
    app.wait_for("label:Agent command")?;
    app.wait_for("text:/^Enter a command above to use it in new sessions\\.$/")?;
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
    let host_a = icebowd::start(Config {
        home: bench_a.home.clone(),
        pace: Duration::from_millis(5),
        agent: agent.clone(),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let host_b = icebowd::start(Config {
        home: home_b.clone(),
        pace: Duration::from_millis(5),
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();

    // Add a project on each host so both have populated state.
    bench_a.project("alpha-repo");
    let proj_b = home_b.join("code").join("beta-repo");
    std::fs::create_dir_all(proj_b.join(".git")).unwrap();
    let path_b = proj_b.to_string_lossy().into_owned();
    assert!((0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        icebow_client::ask_once(&home_b, icebow_proto::Call::AddProject { path: path_b.clone() }).is_ok()
    }));

    unsafe { std::env::set_var("ICEBOW_HOME", &bench_a.home) };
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

    unsafe { std::env::set_var("ICEBOW_HOME", &home_b) };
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
    for name in ["Icebow", "Soflover", "mPDF", "Leaflet", "Harbor", "Beacon"] {
        bench.project(name);
    }
    let mut app = bench.mac(PANES);
    app.wait_for("text:/^Icebow$/")?;

    // Create 5 sessions so All mode has more than the 4-session empty-state preview cap.
    for n in 1..=5 {
        let title = format!("Task {n}");
        say(&mut app, &title)?;
        let sid = bench.session_id_by_title(&title);
        let row = format!("id:session-{}", sid.0);
        app.wait_until(&format!("session {n} started"), Duration::from_secs(10), move |s| {
            s.selected(&row).unwrap_or(false)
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

    // Back on the Start page (which also binds ⌘1), ⌘K lands in Repos; from All, ⌘1 runs the palette's
    // first session row.
    app.press_key("mod+k")?;
    app.wait_for("id:palette-list >> text:/^New session in$/")?;
    assert_eq!(app.screen().count("id:palette-list >> text:/^Sessions$/")?, 0, "the Start page opens Repos");
    app.press_key("shift+tab")?;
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

#[test]
fn mobile_pull_down_opens_touch_command_palette_and_avoids_keyboard_and_safe_area() -> Result<(), String> {
    let bench = Bench::new("mobile-pull-palette");
    let _host = bench.host(5);
    bench.project("Icebow");
    bench.project("Leaflet");

    let mut config = EngineConfig::new(Root::of::<icebow::App>().links_json(include_str!("../../nsh.json")));
    config.viewport = Size::new(Points(390.0), Points(844.0));
    config.environment.os = nsh_core::platform::Os::Ios;
    config.environment.idiom = nsh_core::platform::Idiom::Phone;
    config.environment.safe_area =
        nsh_core::EdgeInsets { top: Points(59.0), right: Points(0.0), bottom: Points(34.0), left: Points(0.0) };
    config.environment.keyboard_height = Points(0.0);
    let mut phone = Headless::start(config).map_err(|e| e.to_string())?;
    phone.wait_for("Nothing here yet")?;
    say(&mut phone, "Check mobile pull palette")?;
    phone.wait_for(FOLDED)?;
    phone.back()?;
    phone.wait_for_gone(FOLDED, GONE)?;
    phone.wait_for("id:feed")?;

    // Pinned inline search bar is replaced by pull-to-command.
    assert_eq!(phone.screen().count(SEARCHED)?, 0, "phone list should not render the pinned search bar");
    assert_eq!(phone.screen().count("id:pull-command-pill")?, 1, "pull-command pill should be mounted");

    // Pull down past threshold to open the Command Palette.
    phone.drag(
        "id:feed",
        nsh_core::geometry::Point::new(Points(0.0), Points(180.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for("id:command-palette")?;
    phone.wait_for("id:palette-close")?;
    phone.wait_for("id:palette-mode")?;
    phone.wait_for("id:palette-row-0")?;

    // Simulate iOS software keyboard rising and verify the palette clears both safe area top and keyboard bottom.
    phone.set_environment("keyboard rises", |env| {
        env.keyboard_height = Points(336.0);
    })?;
    phone.settle();
    let card = phone.screen().layout("id:command-palette")?.ok_or("command-palette missing")?.bounds;
    assert!(
        (59.0..=80.0).contains(&card.origin.y.0),
        "palette top {} should sit right below iOS top safe area (59pt) without double inset",
        card.origin.y.0
    );
    assert!(
        card.size.height.0 >= 160.0,
        "palette card height {} should not collapse above keyboard",
        card.size.height.0
    );
    assert!(
        card.origin.y.0 + card.size.height.0 <= 844.0 - 336.0 + 1.0,
        "palette bottom {} should stay above keyboard top {}",
        card.origin.y.0 + card.size.height.0,
        844.0 - 336.0
    );

    // Desktop keyboard footer is omitted on touch devices; rows meet 44pt touch target height.
    assert_eq!(phone.screen().count("id:command-palette >> text:/Navigate/")?, 0, "touch palette hides desktop footer");
    let first_row = phone.screen().layout("id:palette-row-0")?.ok_or("palette-row-0 missing")?.bounds;
    assert!(first_row.size.height.0 >= 44.0, "mobile palette row height {} should be >= 44pt", first_row.size.height.0);

    // Switching to Commands shows touch-relevant commands and hides desktop/split-pane-only ones.
    phone.press("id:palette-mode >> Commands")?;
    phone.wait_for("id:palette-list >> text:/^Open Settings$/")?;
    assert_eq!(phone.screen().count("id:palette-list >> text:/^Customize Shortcuts/")?, 0);
    assert_eq!(phone.screen().count("id:palette-list >> text:/^Split Terminal Right$/")?, 0);
    assert_eq!(phone.screen().count("id:palette-list >> text:/^Toggle Glance$/")?, 0);

    // Explicit close button dismisses the palette cleanly, and a second pull re-opens it.
    phone.press("id:palette-close")?;
    phone.wait_for_gone("id:command-palette", GONE)?;
    phone.set_environment("keyboard hides", |env| {
        env.keyboard_height = Points(0.0);
    })?;
    phone.wait(Duration::from_millis(80))?;
    phone.drag(
        "id:feed",
        nsh_core::geometry::Point::new(Points(0.0), Points(180.0)),
        nsh_testing::DragOptions::default(),
    )?;
    phone.wait_for("id:command-palette")?;

    // Searching and tapping the session opens it and closes the palette.
    phone.type_text("id:palette-input", "mobile pull")?;
    phone.wait_for("id:palette-list >> Check mobile pull palette")?;
    phone.press("id:palette-row-0")?;
    phone.wait_for_gone("id:command-palette", GONE)?;
    phone.wait_for(FOLDED)?;

    // Tablet sidebar (`side_list_with_pull`) also replaces the pinned search bar with pull-to-palette.
    let mut tablet = bench.touch(PANES);
    tablet.wait_for("id:inbox")?;
    assert_eq!(tablet.screen().count(SEARCHED)?, 0, "tablet sidebar should not render the pinned search bar");
    tablet.drag(
        "id:inbox",
        nsh_core::geometry::Point::new(Points(0.0), Points(180.0)),
        nsh_testing::DragOptions::default(),
    )?;
    tablet.wait_for("id:command-palette")?;
    tablet.press("id:palette-close")?;
    tablet.wait_for_gone("id:command-palette", GONE)?;

    Ok(())
}
