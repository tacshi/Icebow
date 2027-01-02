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
    let chosen = |appearance: &str, icon: &str| {
        let version = env!("CARGO_PKG_VERSION");
        format!(
            "appearance={appearance}\nicon={icon}\nlocal_host=on\nwelcomed=role,agents,history,permissions,phone\nseen_version={version}\n"
        )
    };
    assert_eq!(kept(), chosen("dark", "glacier"));
    let icon = if cfg!(any(target_os = "macos", target_os = "ios")) {
        app.wait_for("label:Glacier, chosen")?;
        app.press("label:Frost")?;
        app.wait_for("label:Frost, chosen")?;
        assert_eq!(kept(), chosen("dark", "frost"));
        "frost"
    } else {
        assert_eq!(app.screen().count("label:Glacier, chosen")?, 0);
        "glacier"
    };
    app.press("text:/^System$/")?;
    assert_eq!(kept(), chosen("system", icon));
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
        app.wait_for("text:/^Open all your files$/")?;
        app.wait_for("text:/^These apply to every agent on this computer/")?;
        let (allowed, asked) = (app.screen().count("text:/^Allowed$/")?, app.screen().count("label:/^Set up /")?);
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
    assert_eq!(
        app.screen().count("label:/^Absent, /")?,
        0,
        "uninstalled agents stay in the Add Agent picker rather than cluttering the rail"
    );
    assert_eq!(app.screen().count("text:Choose for me")?, 0);
    assert_eq!(app.screen().count("label:Agent command")?, 0);
    app.press("label:Use in Icebow")?;
    app.wait_for("text:/^Hidden from new sessions and the quota bar/")?;
    assert_eq!(app.screen().count("label:/^Quill, .*new sessions start with it/")?, 0);
    app.press("label:Use in Icebow")?;
    app.wait_for("text:/^New sessions on this computer start with it/")?;
    app.wait_for("label:/^Quill, .*new sessions start with it\\. Selected$/")?;
    assert_eq!(app.screen().count("label:/^Another agent, /")?, 0);
    app.press("label:Add agent")?;
    app.wait_for("id:agents-add-picker")?;
    app.wait_for("id:agents-add-absent-acp")?;
    app.press("id:agents-add-custom")?;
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
fn agy_says_which_product_it_is_where_agents_are_added_and_is_found_by_it() -> Result<(), String> {
    let bench = Bench::new("agents-agy");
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
        agents: vec![
            known("agy", "agy", false),
            known("absent-acp", "Absent", false),
            known("quill-acp", "Quill", true),
        ],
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
    app.wait_for("label:/^Quill, .*Selected$/")?;
    assert_eq!(app.screen().count("text:/Google Antigravity CLI/")?, 0, "only agy says it");
    app.press("label:Add agent")?;
    app.wait_for("id:agents-add-absent-acp")?;
    app.wait_for("id:agents-add-agy >> text:/^Google Antigravity CLI \u{b7} /")?;
    app.type_text("id:agents-add-search", "antigravity")?;
    app.wait_for_gone("id:agents-add-absent-acp", GONE)?;
    app.press("id:agents-add-agy")?;
    app.wait_for("id:agents-detail-header >> text:/^agy$/")?;
    app.wait_for("id:agents-detail-header >> text:/^Google Antigravity CLI \u{b7} /")?;
    Ok(())
}

/// A host tells its settings whenever any of them changes, as when it has checked its agents: a press
/// on an agent to add must reach it all the same.
#[test]
fn an_agent_to_add_takes_a_press_while_the_host_tells_its_settings() -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};

    const ABSENT: usize = 10;
    let bench = Bench::new("agents-add-told");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: String, name: String, found: bool| icebowd::KnownAgent {
        id,
        name,
        command: vec![scripted.clone()],
        found,
        listed: None,
    };
    let mut agents = vec![known("quill-acp".into(), "Quill".into(), true)];
    agents.extend((0..ABSENT).map(|n| known(format!("absent-{n}"), format!("Absent {n}"), false)));
    let _host = icebowd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents,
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
    app.wait_for("label:/^Quill, .*Selected$/")?;

    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let telling = scope.spawn(|| {
            let mut told = 0;
            while !done.load(Ordering::Relaxed) {
                let value = if told % 2 == 0 { "false" } else { "true" };
                let call = icebow_proto::Call::Set { key: "prefer_global_agents".into(), value: value.into() };
                if icebow_client::ask_once(&bench.home, call).is_ok() {
                    told += 1;
                }
            }
            told
        });
        let added = (0..ABSENT).try_for_each(|n| {
            app.press("label:Add agent")?;
            app.press(&format!("id:agents-add-absent-{n}"))?;
            app.wait_for(&format!("id:agents-detail-header >> text:/^Absent {n}$/"))
        });
        done.store(true, Ordering::Relaxed);
        let told = telling.join().unwrap();
        added?;
        assert!(told >= ABSENT, "the host told its settings only {told} times");
        Ok(())
    })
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

    let mut config = EngineConfig::new(bench.root());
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
    assert_eq!(phone.screen().count("id:palette-list >> text:/^Toggle Overview$/")?, 0);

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

const RUN_HERE: &str = "label:Run sessions on this computer";
const RUNS_ELSEWHERE: &str = "This computer only controls sessions on your paired computers.";

#[test]
fn turning_off_sessions_here_asks_first_while_one_runs_and_leaves_them_on_when_cancelled() -> Result<(), String> {
    let bench = Bench::new("sessions-off-busy");
    let _host = bench.host(3000);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Something long")?;
    app.wait_for(LIVE)?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Keep awake$/")?;
    let top = |app: &Headless, selector: &str| -> Result<f32, String> {
        Ok(app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?.bounds.origin.y.0)
    };
    assert!(top(&app, RUN_HERE)? > top(&app, "text:/^Keep awake$/")?, "the switch comes last in its group");

    app.press(RUN_HERE)?;
    let asked: Vec<_> = app.screen().dialogs().iter().map(|dialog| dialog.title.clone().unwrap_or_default()).collect();
    assert_eq!(asked, ["Stop 1 active session?"]);
    app.wait_for("text:/^Keep awake$/")?;
    assert_eq!(app.screen().count(RUNS_ELSEWHERE)?, 0, "cancelling leaves sessions running here");

    app.on_dialog(|_| nsh_testing::DialogAnswer::Press("Turn Off".into()));
    app.press(RUN_HERE)?;
    app.wait_for(RUNS_ELSEWHERE)?;
    app.wait_for_gone("text:/^Keep awake$/", GONE)?;
    Ok(())
}

#[test]
fn turning_off_sessions_here_asks_nothing_when_none_runs_and_no_device_is_paired() -> Result<(), String> {
    let bench = Bench::new("sessions-off-idle");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Keep awake$/")?;
    app.press(RUN_HERE)?;
    app.wait_for(RUNS_ELSEWHERE)?;
    assert!(app.screen().dialogs().is_empty());
    Ok(())
}

#[test]
fn keep_display_awake_follows_keep_awake_in_settings() -> Result<(), String> {
    let bench = Bench::new("settings-keep-display-awake");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("text:/^Keep awake$/")?;
    app.wait_for("text:/^Keep display awake$/")?;
    let top = |app: &Headless, selector: &str| -> Result<f32, String> {
        Ok(app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?.bounds.origin.y.0)
    };
    let awake_top = top(&app, "text:/^Keep awake$/")?;
    let display_top = top(&app, "text:/^Keep display awake$/")?;
    let run_here_top = top(&app, RUN_HERE)?;
    assert!(
        display_top > awake_top && run_here_top > display_top,
        "Keep display awake sits between Keep awake and Run sessions"
    );

    app.wait_for("Also keeps the display from dimming or sleeping while Keep awake is active.")?;
    let stays_awake = !cfg!(target_os = "linux")
        || std::process::Command::new("systemd-inhibit")
            .args(["--what=idle", "--mode=block", "true"])
            .output()
            .is_ok_and(|done| done.status.success());
    let display_stays_awake = stays_awake && !cfg!(target_os = "linux");

    app.press("id:settings-body >> text:/^Always$/")?;
    if stays_awake {
        app.wait_for("Holding system awake \u{00b7} Always on.")?;
    }
    app.press("label:Keep display awake")?;
    if display_stays_awake {
        app.wait_for("Holding system and display awake \u{00b7} Always on.")?;
    }

    app.press("id:settings-body >> text:/^Off$/")?;
    app.wait_for("Turn on Keep awake above to prevent the display from sleeping.")?;
    app.press("id:settings-body >> text:/^Always$/")?;
    app.wait_for("Also keeps the display from dimming or sleeping while Keep awake is active.")?;
    if display_stays_awake {
        app.wait_for("Holding system and display awake \u{00b7} Always on.")?;
    }

    app.press("label:Keep display awake")?;
    if stays_awake {
        app.wait_for("Holding system awake \u{00b7} Always on.")?;
    }
    Ok(())
}

#[test]
fn what_is_under_a_plugins_name_starts_where_the_name_does() -> Result<(), String> {
    let bench = Bench::new("settings-plugins");
    let _host = bench.host(5);
    let start = |app: &Headless, words: &str| -> Result<f32, String> {
        Ok(app.screen().layout(words)?.ok_or_else(|| format!("{words} is not laid out"))?.bounds.origin.x.0)
    };
    for (mut app, settings) in [(bench.mac(PANES), "label:Settings"), (bench.touch(PHONE), "id:open-settings")] {
        app.wait_for("Nothing here yet")?;
        app.press(settings)?;
        app.wait_for("text:/^Plugins$/")?;
        app.press("text:/^Plugins$/")?;
        // One that is installed, and one that is there to install.
        for (row, name, about) in [
            ("id:settings-plugin-preview-tunnel", "text:/^Preview Tunnel/", "text:/^Opens local dev servers/"),
            ("id:settings-builtin-plugin-linear", "text:/^Linear Issues/", "text:/^Search @linear/"),
        ] {
            app.wait_for(about)?;
            let (row_at, name_at, about_at) = (start(&app, row)?, start(&app, name)?, start(&app, about)?);
            assert_eq!(name_at, about_at, "{row}: the description is under the name");
            assert!(name_at > row_at + 18.0, "{row}: both are past the icon");
        }
    }
    Ok(())
}

#[test]
fn an_agent_changes_the_settings_of_the_app_as_the_person_lets_it() -> Result<(), String> {
    let bench = Bench::new("settings-asked");
    let _host = computer(&bench.home, true);
    let mut app = bench.mac(PANES);
    app.wait_for("label:Where: No project")?;
    let kept = || std::fs::read_to_string(bench.home.join("prefs")).unwrap_or_default();
    let change = |key: &str, value: &str| {
        format!(r#"use icebow.settings {{"action":"change","changes":[{{"key":"{key}","value":"{value}"}}]}}"#)
    };
    say(&mut app, &change("appearance", "dark"))?;
    app.wait_for("text:/^Changed a setting$/")?;
    app.wait_for("text:/^system \u{2192} dark$/")?;
    assert!(kept().starts_with("appearance=dark\n"), "{}", kept());
    app.press("text:/^Undo$/")?;
    app.wait_for("text:/^Undid a change of settings$/")?;
    assert!(kept().starts_with("appearance=system\n"), "{}", kept());

    say(&mut app, &change("notifications", "off"))?;
    app.wait_for("text:/^Change this setting on /")?;
    app.wait_for("text:/Show notifications: on \u{2192} off/")?;
    assert!(!kept().contains("notifications=off"));
    app.press("text:/^Yes$/")?;
    app.wait_for("text:/^on \u{2192} off$/")?;
    assert!(kept().contains("notifications=off"), "{}", kept());

    say(&mut app, &change("system-permissions", ""))?;
    app.wait_for("id:settings >> id:settings-body")?;
    app.wait_for("id:settings-body >> text:/^What agents may do$/")?;
    Ok(())
}
