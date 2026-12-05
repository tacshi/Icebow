use super::*;

#[test]
fn settings_change_how_the_app_looks_its_icon_and_what_the_host_is_called() -> Result<(), String> {
    let bench = Bench::new("settings");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Saved to Downloads$/")?;
    assert!(!app.screen().enabled("text:/^Save$/")?);
    app.clear("label:Computer name")?;
    app.type_text("label:Computer name", "The studio Mac")?;
    app.press("text:/^Save$/")?;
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
    app.wait_for("text:/^The studio Mac: Gannet\u{2019}s host /")?;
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
    app.type_text("label:Search settings", "relay")?;
    app.wait_for_gone("id:settings >> text:/^Appearance$/", GONE)?;
    app.press("id:settings >> text:/^Devices$/")?;
    app.wait_for("text:/^Away from home$/")?;
    app.clear("label:Search settings")?;
    app.type_text("label:Search settings", "nothing at all")?;
    app.wait_for("Nothing in Settings goes by that.")?;
    app.press("id:settings-backdrop")?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    app.wait_for("Nothing here yet")?;
    Ok(())
}

#[test]
fn what_gannet_tells_agents_is_changed_or_turned_off_in_settings_and_its_own_words_put_back() -> Result<(), String> {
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
    assert_eq!(app.screen().count("label:Handing over files")?, 0, "how Gannet works is not changed here");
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
    app.press("text:/^Use Gannet\u{2019}s words$/")?;
    app.wait_for_gone("text:/^Yours$/", GONE)?;
    let back = kept(&app, "label:Tidying up after a merge")?;
    assert!(back.starts_with("Once work is merged"), "{back}");
    // Toggle off and back on with the switch (consistent with Agents).
    app.press("id:instruction-browsing >> label:Use Looking at web pages")?;
    app.wait_for("id:instruction-browsing >> text:/^Off$/")?;
    assert_eq!(app.screen().count("label:Looking at web pages")?, 0, "a piece turned off stays folded");
    app.press("id:instruction-browsing >> label:Use Looking at web pages")?;
    app.wait_for_gone("id:instruction-browsing >> text:/^Off$/", GONE)?;
    // Delete a seed template from its unfolded details, then restore it.
    app.press("id:instruction-browsing >> text:/^Looking at web pages$/")?;
    app.wait_for("id:instruction-browsing >> text:/^Delete$/")?;
    app.press("id:instruction-browsing >> text:/^Delete$/")?;
    app.wait_for_gone("id:instruction-browsing", GONE)?;
    app.wait_for("text:/^Restore removed \\(1\\)$/")?;
    app.press("text:/^Restore removed \\(1\\)$/")?;
    app.wait_for("label:Restore Looking at web pages")?;
    app.press("label:Restore Looking at web pages")?;
    app.wait_for("id:instruction-browsing")?;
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
        app.wait_for("Every agent Gannet starts on this computer can do these.")?;
        assert_eq!(app.screen().count("text:/^Allowed$/")?, 2);
        assert_eq!(app.screen().count("label:/^Allow /")?, 0);
    } else if cfg!(target_os = "macos") {
        app.wait_for("text:/^Full Disk Access$/")?;
        app.wait_for("text:/^The system asks about every agent Gannet starts on this computer/")?;
        let (allowed, asked) = (app.screen().count("text:/^Allowed$/")?, app.screen().count("label:/^Allow /")?);
        assert_eq!(allowed + asked, 3, "{allowed} allowed, {asked} to ask for");
    } else {
        app.wait_for("Gannet knows of nothing this computer has to allow first.")?;
    }
    close_settings(&mut app)?;
    app.wait_for_gone("text:/^What agents may do$/", GONE)?;
    Ok(())
}

#[test]
fn the_agent_is_chosen_in_settings_among_those_installed() -> Result<(), String> {
    let bench = Bench::new("agents");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str, found: bool| gannetd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found,
        listed: None,
    };
    let _host = gannetd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("absent-acp", "Absent", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("text:/^Agents$/")?;
    app.wait_for("label:/^Quill, .*new sessions start with it\\. Selected$/")?;
    app.wait_for("text:/^New sessions on this computer start with it/")?;
    app.wait_for("label:Use in Gannet")?;
    app.wait_for("label:/^Absent, Not installed\\. Show its settings$/")?;
    assert_eq!(app.screen().count("text:Choose for me")?, 0);
    assert_eq!(app.screen().count("label:Agent command")?, 0);
    app.press("label:Use in Gannet")?;
    app.wait_for("text:/^Hidden from new sessions and the quota bar/")?;
    assert_eq!(app.screen().count("label:/^Quill, .*new sessions start with it/")?, 0);
    app.press("label:Use in Gannet")?;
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
fn settings_switch_computers_without_a_redundant_heading() -> Result<(), String> {
    let bench = Bench::new("computer-scope");
    let _host = linked_host(&bench.home);
    let pc_home = std::env::temp_dir().join(format!("mf-app-scope-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&bench.home, &long, "The studio PC", true)?;
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for("label:Settings")?;
    app.press("label:Settings")?;
    app.press("id:settings >> text:/^Agents$/")?;
    app.wait_for("text:/^The studio PC$/")?;
    assert_eq!(app.screen().count("text:/^Computer$/")?, 0, "no redundant Computer heading or row label");
    app.press("text:/^The studio PC$/")?;
    app.wait_for("text:/on The studio PC/")?;

    let wait_pc_settings = |what: &str, check: fn(&gannet_proto::HostSettings) -> bool| -> Result<(), String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if let Ok(gannet_client::Update::Settings(s)) = pc_heard.recv_timeout(Duration::from_millis(50))
                && check(&s)
            {
                return Ok(());
            }
        }
        Err(format!("timed out waiting for PC settings: {what}"))
    };

    // Roles and Instructions are unified across devices (no per-computer switcher) and sync both ways.
    app.press("id:settings >> text:/^Roles$/")?;
    app.wait_for("text:/^Configured roles$/")?;
    assert_eq!(app.screen().count("text:/^The studio PC$/")?, 0, "Roles has no per-computer switcher");
    app.type_text("label:New role handle", "security")?;
    app.type_text("label:New role label", "Security")?;
    app.press("text:/^Add role$/")?;
    app.wait_for("id:settings-role-security")?;
    wait_pc_settings("role @security synced to PC", |s| {
        s.roles.iter().any(|r| r.handle == "security" && r.label == "Security")
    })?;

    app.press("id:settings >> text:/^Instructions$/")?;
    app.wait_for("text:/^Tidying up after a merge$/")?;
    assert_eq!(app.screen().count("text:/^The studio PC$/")?, 0, "Instructions has no per-computer switcher");
    app.type_text("label:Your own words", "Prefer short replies.")?;
    app.press("text:/^Save$/")?;
    wait_pc_settings("own_words synced to PC", |s| s.own_words == "Prefer short replies.")?;

    // Reverse direction: an edit made directly on The studio PC syncs back to the Mac UI.
    asked(&pc_own, gannet_proto::Call::Set { key: "instruction-off:browsing".into(), value: "true".into() })?;
    app.wait_for("id:instruction-browsing >> text:/^Off$/")?;

    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

#[test]
fn projects_settings_switch_computers_and_place_github_above_folders() -> Result<(), String> {
    let bench = Bench::new("projects-scope");
    let _host = linked_host(&bench.home);
    let pc_home = std::env::temp_dir().join(format!("mf-app-projects-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&bench.home, &long, "The studio PC", true)?;
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.project("local-repo");
    let remote_repo = pc_home.join("code/windows-build");
    std::fs::create_dir_all(&remote_repo).unwrap();
    asked(&pc_own, gannet_proto::Call::AddProject { path: remote_repo.to_string_lossy().into_owned() })?;
    app.wait_for("label:Settings")?;
    app.press("label:Settings")?;
    app.wait_for("id:settings")?;
    app.press("id:settings >> text:/^Projects$/")?;
    app.wait_for("id:settings-body >> text:/^The studio PC$/")?;
    app.wait_for("id:settings-body >> text:/^local-repo$/")?;
    assert_eq!(app.screen().count("text:/^Computer$/")?, 0, "no redundant Computer heading");
    assert_eq!(
        app.screen().count("id:settings-body >> text:/^windows-build$/")?,
        0,
        "remote projects are in their computer tab, not stacked below local projects"
    );
    let github = app
        .screen()
        .layout("id:settings-body >> label:GitHub integration")?
        .ok_or("GitHub integration toggle is not laid out")?
        .bounds;
    let local_row = app
        .screen()
        .layout("id:settings-body >> text:/^local-repo$/")?
        .ok_or("local-repo row is not laid out")?
        .bounds;
    assert!(
        github.origin.y.0 < local_row.origin.y.0,
        "GitHub integration ({:?}) must appear above project rows ({:?})",
        github,
        local_row
    );
    // Toggle GitHub integration off and back on for this computer.
    app.press("id:settings-body >> label:GitHub integration")?;
    app.press("id:settings-body >> label:GitHub integration")?;
    app.press("id:settings-body >> text:/^The studio PC$/")?;
    app.wait_for("id:settings-body >> text:/^windows-build$/")?;
    assert_eq!(
        app.screen().count("id:settings-body >> text:/^local-repo$/")?,
        0,
        "local projects are hidden when viewing the remote computer tab"
    );
    let remote_github = app
        .screen()
        .layout("id:settings-body >> label:GitHub integration")?
        .ok_or("remote GitHub integration toggle is not laid out")?
        .bounds;
    let remote_row = app
        .screen()
        .layout("id:settings-body >> text:/^windows-build$/")?
        .ok_or("windows-build row is not laid out")?
        .bounds;
    assert!(
        remote_github.origin.y.0 < remote_row.origin.y.0,
        "GitHub integration ({:?}) must appear above remote project rows ({:?})",
        remote_github,
        remote_row
    );
    let _ = std::fs::remove_dir_all(&pc_home);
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

    // Opening Command Palette and blurring its input (clicking mode pill) still closes on Escape.
    app.press_key("mod+shift+p")?;
    app.wait_for("id:command-palette")?;
    app.press("id:command-palette >> text:/^All$/")?;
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
    app.wait_for_gone("id:file-view", GONE)?;
    app.wait_for("text:/^“echo selected”$/")?;
    app.wait_for("text:/^why!$/")?;
    Ok(())
}
