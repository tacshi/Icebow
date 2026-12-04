use super::*;

#[test]
fn a_project_is_ticked_in_the_line_and_the_session_runs_in_it() -> Result<(), String> {
    let bench = Bench::new("place");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    app.wait_for("label:Where: No folder")?;
    bench.project("storefront");
    app.wait_for("label:Where: storefront")?;
    app.press("label:Where: storefront")?;
    app.wait_for("label:storefront, chosen")?;
    done_choosing(&mut app)?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in storefront")?;
    assert_eq!(app.screen().count("text:No folder")?, 0);
    Ok(())
}

#[test]
fn on_a_computer_the_bar_names_the_open_session_by_its_folder_and_its_title() -> Result<(), String> {
    let bench = Bench::new("bar-title");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.project("storefront");
    app.wait_for("label:Where: storefront")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("text:storefront / Look around")?;
    let screen = app.screen();
    let mark = screen.span_style("text:/^St$/ >> nth=0")?.color.0;
    let prefix = screen.span_style("text:storefront / ")?.color.0;
    let title = screen.span_style("text:storefront / Look around >> text:Look around")?.color.0;
    assert_eq!(prefix, mark, "the bar prefix wears the project's colour");
    assert_ne!(prefix, title, "the bar prefix stands apart from the session's title");
    Ok(())
}

#[test]
fn projects_whose_names_give_the_same_hue_wear_colours_of_their_own_on_a_computer_and_a_phone() -> Result<(), String> {
    let bench = Bench::new("hues");
    let _host = bench.host(5);
    bench.project("Gannet");
    bench.project("Leaflet");
    let (gannet, leaflet) = marks(&mut bench.mac(COLUMN))?;
    assert_ne!(gannet, leaflet, "Gannet's mark and Leaflet's wear different colours");
    assert_eq!(marks(&mut bench.touch(PHONE))?, (gannet, leaflet), "a phone shows them in the same colours");
    Ok(())
}

/// The colours of the letters of Gannet's mark and of Leaflet's, in the Line's list of where to work.
fn marks(app: &mut nsh_testing::Headless) -> Result<(u32, u32), String> {
    app.wait_for("Nothing here yet")?;
    compose(app)?;
    app.wait_for("label:/^Where: /")?;
    app.press("label:/^Where: /")?;
    app.wait_for("label:/^Gannet/")?;
    app.wait_for("label:/^Leaflet/")?;
    let screen = app.screen();
    let letters = |of: &str| screen.span_style(&format!("text:/^{of}$/ >> nth=0")).map(|style| style.color.0);
    Ok((letters("Ga")?, letters("Le")?))
}

#[test]
fn the_line_names_the_branch_of_the_folder_chosen_and_follows_it_when_switched() -> Result<(), String> {
    let bench = Bench::new("branch");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.press_key("Escape")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    git(&bench.home.join("code/tide-tables"), &["switch", "--quiet", "-c", "tide-fix"]);
    app.wait_for("label:Branch: tide-fix, in the folder itself")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in tide-tables, branch tide-fix")?;
    Ok(())
}

#[test]
fn a_new_branch_starts_from_main_or_from_the_branch_checked_out_once_that_holds_work_of_its_own() -> Result<(), String>
{
    let bench = Bench::new("from-main");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let folder = bench.home.join("code/tide-tables");
    git(&folder, &["switch", "--quiet", "-c", "tide-fix"]);
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.press_key("Escape")?;
    app.wait_for(NEW_FROM_MAIN)?;
    app.press("label:/^Branch: /")?;
    app.wait_for("label:A new branch from main, chosen")?;
    app.wait_for("label:Here, on tide-fix")?;
    let offered = app.screen().count("label:A new branch from tide-fix")?;
    assert_eq!(offered, 0, "a branch with nothing of its own is no place to start");
    app.press_key("Escape")?;
    std::fs::write(folder.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\n").unwrap();
    git(&folder, &["commit", "--quiet", "-am", "fix tuesday"]);
    app.press("label:/^Branch: /")?;
    app.wait_for("label:A new branch from tide-fix")?;
    app.press_key("Escape")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:/^Runs in tide-tables, branch gannet.w[0-9]+$/")?;
    let worktrees = std::fs::read_dir(bench.home.join("worktrees")).unwrap();
    let session = worktrees.flatten().next().expect("the session's worktree").path();
    let started = git(&session.join("tide-tables"), &["rev-parse", "HEAD"]);
    assert_eq!(started, git(&folder, &["rev-parse", "main"]), "it starts from main, not from tide-fix");
    assert_eq!(git(&folder, &["branch", "--show-current"]), "tide-fix", "the folder stays on its branch");
    Ok(())
}

#[test]
fn a_session_carries_on_an_open_pull_request_on_its_branch_in_a_folder_of_its_own() -> Result<(), String> {
    let bench = Bench::new("carried");
    let gh = built("examples/fake_gh");
    let _told = Told::that(&[("GANNET_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let folder = bench.home.join("code/tide-tables");
    git(&folder, &["branch", "tide-fix"]);
    git(&folder, &["branch", "harbour-lights"]);
    std::fs::write(folder.join(".git/fake-open-pr"), "tide-fix").unwrap();
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    app.press_key("Escape")?;
    app.press("label:/^Branch: /")?;
    app.wait_for("label:Carry on a branch")?;
    app.press("label:Carry on a branch")?;
    app.wait_for("label:#12 Fix the Tuesday times")?;
    app.wait_for("label:harbour-lights")?;
    let twice = app.screen().count("label:tide-fix")?;
    assert_eq!(twice, 0, "a pull request's branch shows once, as the pull request");
    app.press("label:#12 Fix the Tuesday times")?;
    app.wait_for("label:Pull request #12, in a folder of its own")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in tide-tables, branch tide-fix")?;
    assert_eq!(git(&folder, &["branch", "--show-current"]), "main", "the folder itself stays on main");
    Ok(())
}

#[test]
fn a_session_in_a_worktree_shows_the_branch_it_is_on_once_it_is_renamed_there() -> Result<(), String> {
    let bench = Bench::new("renamed");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    app.press_key("Escape")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:/^Runs in tide-tables, branch gannet.w[0-9]+$/")?;
    let worktrees = std::fs::read_dir(bench.home.join("worktrees")).unwrap();
    let session = worktrees.flatten().next().expect("the session's worktree").path();
    git(&session.join("tide-tables"), &["branch", "--move", "tide-fix"]);
    app.wait_for("label:Runs in tide-tables, branch tide-fix")?;
    Ok(())
}

#[test]
fn a_project_is_removed_in_settings_and_not_from_the_picker() -> Result<(), String> {
    let bench = Bench::new("forget");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.project("storefront");
    app.wait_for("label:Where: storefront")?;
    app.press("label:Where: storefront")?;
    app.wait_for("label:storefront, chosen")?;
    assert_eq!(app.screen().count("label:Remove storefront")?, 0, "projects are removed in Settings");
    done_choosing(&mut app)?;
    app.press("label:Settings")?;
    app.press("text:/^Projects$/")?;
    app.wait_for("text:/^storefront$/")?;
    app.press("label:Remove storefront")?;
    app.wait_for("text:/^No projects yet.$/")?;
    close_settings(&mut app)?;
    app.press("label:Where: No folder")?;
    app.wait_for("text:/^No projects yet\\.$/")?;
    assert!(bench.home.join("code/storefront/.git").is_dir());
    Ok(())
}

#[test]
fn a_phone_adds_a_folder_of_its_computers_from_the_folders_that_computer_lists() -> Result<(), String> {
    let bench = Bench::new("browse");
    let _elsewhere = Elsewhere::new();
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let code = host_home.join("code");
    std::fs::create_dir_all(code.join("tide-tables/.git")).unwrap();
    std::fs::create_dir_all(code.join("notes")).unwrap();
    let digits = invited(&own, &heard)?.0;
    assert!(own.ask(gannet_proto::Call::AddProject { path: code.join("notes").to_string_lossy().into_owned() }));
    let mut app = bench.app(COLUMN);
    app.wait_for("Pair with your computer")?;
    app.open_with_url(&format!("gannet1:{digits}"))?;
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    app.wait_for("label:Where: notes")?;
    app.press("label:Where: notes")?;
    app.wait_for("label:notes, chosen")?;
    app.press("text:/^Add a folder/")?;
    app.wait_for("Choose a folder")?;
    app.wait_for("text:/^Home$/")?;
    app.press("text:/^code$/")?;
    app.wait_for("text:/^tide-tables$/")?;
    app.wait_for("A project already")?;
    app.press("text:/^tide-tables$/")?;
    app.wait_for("No folders in here.")?;
    app.press("label:Back")?;
    app.wait_for("text:/^tide-tables$/")?;
    app.press("text:/^tide-tables$/")?;
    app.wait_for("text:/^Add tide-tables$/")?;
    app.press("text:/^Add tide-tables$/")?;
    app.wait_for("label:tide-tables, chosen")?;
    app.wait_for("text:notes +1")?;
    Ok(())
}

#[test]
fn a_phone_adds_and_removes_its_computers_projects_in_settings() -> Result<(), String> {
    let bench = Bench::new("kept");
    let _elsewhere = Elsewhere::new();
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let code = host_home.join("code");
    std::fs::create_dir_all(code.join("tide-tables/.git")).unwrap();
    std::fs::create_dir_all(code.join("notes")).unwrap();
    let digits = invited(&own, &heard)?.0;
    assert!(own.ask(gannet_proto::Call::AddProject { path: code.join("notes").to_string_lossy().into_owned() }));
    let mut app = bench.app(PANES);
    app.wait_for("Pair with your computer")?;
    app.open_with_url(&format!("gannet1:{digits}"))?;
    app.wait_for("id:inbox")?;
    app.press("label:Settings")?;
    app.press("text:/^Projects$/")?;
    app.wait_for("label:Remove notes")?;
    app.press("text:/^Add a folder/")?;
    app.wait_for("text:/^Home$/")?;
    app.press("text:/^code$/")?;
    app.wait_for("text:/^tide-tables$/")?;
    app.press("text:/^tide-tables$/")?;
    app.wait_for("No folders in here.")?;
    app.press("text:/^Add tide-tables$/")?;
    app.wait_for("label:Remove tide-tables")?;
    app.wait_for("text:/^Add a folder/")?;
    app.press("label:Remove tide-tables")?;
    app.wait_for_gone("label:Remove tide-tables", GONE)?;
    app.wait_for("label:Remove notes")?;
    assert!(code.join("tide-tables/.git").is_dir());
    Ok(())
}

#[test]
fn a_session_sent_for_shows_what_was_said_while_its_folder_is_still_being_made() -> Result<(), String> {
    let bench = Bench::new("being-made");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    let folder = bench.home.join("code/tide-tables");
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    // Carrying on a branch makes its folder before the host answers; the setup hook holds that
    // until the gate is there.
    let gate = bench.home.join("gate");
    let path = gate.to_string_lossy().replace('\\', "/");
    let wait = if cfg!(windows) {
        format!(
            "powershell -NoProfile -Command for($i=0; $i -lt 600 -and -not(Test-Path '{path}'); $i++){{Start-Sleep -Milliseconds 50}}"
        )
    } else {
        format!("i=0; while [ ! -f '{path}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done")
    };
    let config = serde_json::json!({ "worktree": { "setup": [wait] } });
    std::fs::write(folder.join("gannet.json"), config.to_string()).unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["branch", "tide-fix"]);
    bench.project("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    app.press_key("Escape")?;
    app.press("label:/^Branch: /")?;
    app.wait_for("label:Carry on a branch")?;
    app.press("label:Carry on a branch")?;
    app.wait_for("label:tide-fix")?;
    app.press("label:tide-fix")?;
    app.wait_for("text:Carry on tide-fix")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:Look around")?;
    app.wait_for_gone("text:/^Say what you want$/", GONE)?;
    assert_eq!(app.screen().count("label:Work in tide-tables")?, 0, "the start page is gone at once");
    assert!(!gate.exists(), "the host has not answered yet");

    std::fs::write(&gate, "").unwrap();
    app.wait_for("text:Works on tide-fix in a folder of its own")?;
    assert_eq!(app.screen().count("text:/^Say what you want$/")?, 0, "it never went back to the start page");
    Ok(())
}

#[test]
fn picking_a_recent_project_on_another_computer_keeps_the_start_page_in_place() -> Result<(), String> {
    let bench = Bench::new("recent-computers");
    let _host = linked_host(&bench.home);
    bench.project("storefront");
    let pc_home = std::env::temp_dir().join(format!("mf-app-recent-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = linked_host(&pc_home);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let build = pc_home.join("windows-build");
    std::fs::create_dir_all(&build).unwrap();
    asked(&pc_own, gannet_proto::Call::AddProject { path: build.to_string_lossy().into_owned() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&bench.home, &long, "This Mac", true)?;

    let mut app = bench.mac(PANES);
    app.wait_for("text:/^Say what you want$/")?;
    app.wait_for("label:Work in storefront")?;
    app.wait_for("label:Work in windows-build")?;
    let heading = app.screen().id("text:/^Say what you want$/")?;
    let line_top = top_of(&app, LINE)?;
    app.press("label:Work in windows-build")?;
    app.wait_for("label:Where: windows-build, on The studio PC")?;
    assert_eq!(
        app.screen().id("text:/^Say what you want$/")?,
        heading,
        "the start page stays mounted when picking a project on another computer"
    );
    assert!((top_of(&app, LINE)? - line_top).abs() < 1.0, "the Line stays in place across host switches");
    app.press("label:Work in storefront")?;
    app.wait_for("label:Where: storefront")?;
    assert_eq!(
        app.screen().id("text:/^Say what you want$/")?,
        heading,
        "the start page stays mounted when switching back to this computer"
    );
    assert!((top_of(&app, LINE)? - line_top).abs() < 1.0, "the Line stays in place when switching back");

    let mut phone = bench.app(COLUMN);
    phone.wait_for("Nothing here yet")?;
    compose(&mut phone)?;
    phone.wait_for("text:/^Say what you want$/")?;
    phone.wait_for("label:Work in storefront")?;
    phone.wait_for("label:Work in windows-build")?;
    let mobile_heading = phone.screen().id("text:/^Say what you want$/")?;
    phone.press("label:Work in windows-build")?;
    phone.wait_for("label:Where: windows-build, on The studio PC")?;
    assert_eq!(
        phone.screen().id("text:/^Say what you want$/")?,
        mobile_heading,
        "the mobile start page stays mounted when picking a project on another computer"
    );
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}
