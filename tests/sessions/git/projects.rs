use crate::*;

fn pick_project_in_narrow(app: &mut Headless, name: &str) -> Result<(), String> {
    app.press("label:Where: No project")?;
    let label = format!("label:{name}");
    app.wait_for(&label)?;
    app.press(&label)?;
    app.press_key("Escape")
}

#[test]
fn a_project_is_ticked_in_the_line_and_the_session_runs_in_it() -> Result<(), String> {
    let bench = Bench::new("place");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    app.wait_for("label:Where: No project")?;
    bench.project("storefront");
    app.wait_for("label:Where: storefront")?;
    app.press("label:Where: storefront")?;
    app.wait_for("label:storefront, chosen")?;
    done_choosing(&mut app)?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in storefront")?;
    assert_eq!(app.screen().count("text:/^Chat$/")?, 0);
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
fn the_line_names_the_branch_of_the_folder_chosen_and_follows_it_when_switched() -> Result<(), String> {
    let bench = Bench::new("branch");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    pick_project_in_narrow(&mut app, "tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    git(&bench.home.join("code/tide-tables"), &["switch", "--quiet", "-c", "tide-fix"]);
    app.wait_for("label:Branch: tide-fix, in the folder itself")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in tide-tables, add or remove folders")?;
    app.wait_for("label:/^Branch tide-fix$/")?;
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
    pick_project_in_narrow(&mut app, "tide-tables")?;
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
    app.wait_for("label:Runs in tide-tables, add or remove folders")?;
    app.wait_for("label:/^Branch w-[a-z0-9]{6}$/")?;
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
    let _told = Told::that(&[("ICEBOW_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let folder = bench.home.join("code/tide-tables");
    git(&folder, &["branch", "tide-fix"]);
    git(&folder, &["branch", "harbour-lights"]);
    std::fs::write(folder.join(".git/fake-open-pr"), "tide-fix").unwrap();
    pick_project_in_narrow(&mut app, "tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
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
    app.wait_for("label:Runs in tide-tables, add or remove folders")?;
    app.wait_for("label:/^Branch tide-fix$/")?;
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
    pick_project_in_narrow(&mut app, "tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in tide-tables, add or remove folders")?;
    app.wait_for("label:/^Branch w-[a-z0-9]{6}$/")?;
    let worktrees = std::fs::read_dir(bench.home.join("worktrees")).unwrap();
    let session = worktrees.flatten().next().expect("the session's worktree").path();
    git(&session.join("tide-tables"), &["branch", "--move", "tide-fix"]);
    app.wait_for("label:Runs in tide-tables, add or remove folders")?;
    app.wait_for("label:/^Branch tide-fix$/")?;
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
    app.press("label:Where: No project")?;
    app.wait_for("text:/^No projects yet\\.$/")?;
    assert!(bench.home.join("code/storefront/.git").is_dir());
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
    std::fs::write(folder.join("icebow.json"), config.to_string()).unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["branch", "tide-fix"]);
    bench.project("tide-tables");
    pick_project_in_narrow(&mut app, "tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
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
fn switching_machines_keeps_a_shared_project_and_falls_back_to_just_chat() -> Result<(), String> {
    let bench_a = Bench::new("switch-proj-a");
    let home_b = std::env::temp_dir().join(format!("mf-app-switch-proj-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home_b);
    std::fs::create_dir_all(&home_b).unwrap();
    std::fs::write(home_b.join("prefs"), "welcomed=role,agents,history,permissions,phone\n").unwrap();

    let host_a = icebowd::start(Config {
        home: bench_a.home.clone(),
        pace: Duration::from_millis(5),
        agent: None,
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
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();

    let wait_call = |home: &std::path::Path, call: icebow_proto::Call| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match icebow_client::ask_once(home, call.clone()) {
                Ok(v) => return v,
                Err(_) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                Err(why) => panic!("host call failed: {why}"),
            }
        }
    };
    wait_call(&bench_a.home, icebow_proto::Call::Set { key: "name".into(), value: "AlphaMac".into() });
    wait_call(&home_b, icebow_proto::Call::Set { key: "name".into(), value: "BetaPC".into() });

    let mac_icebow = bench_a.home.join("code/Icebow");
    let mac_only = bench_a.home.join("code/MacOnly");
    let pc_icebow = home_b.join("code/Icebow");
    for folder in [&mac_icebow, &mac_only, &pc_icebow] {
        std::fs::create_dir_all(folder).unwrap();
    }
    wait_call(&bench_a.home, icebow_proto::Call::AddProject { path: mac_icebow.to_string_lossy().into_owned() });
    wait_call(&bench_a.home, icebow_proto::Call::AddProject { path: mac_only.to_string_lossy().into_owned() });
    wait_call(&home_b, icebow_proto::Call::AddProject { path: pc_icebow.to_string_lossy().into_owned() });

    let pair = wait_call(&home_b, icebow_proto::Call::Invite {});
    let code: String = pair
        .get("code")
        .and_then(|v| v.as_str())
        .expect("pairing code")
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();

    let mut app = bench_a.mac(PANES);
    app.wait_for("text:/^Say what you want$/")?;
    app.press("label:/^Settings/")?;
    app.wait_for("id:settings >> text:/^Devices$/")?;
    app.press("id:settings >> text:/^Devices$/")?;
    app.wait_for("text:/^Add a computer/")?;
    app.press("text:/^Add a computer/")?;
    app.wait_for("label:Pairing code")?;
    app.type_text("label:Pairing code", &code)?;
    app.wait_for_gone("id:settings", Duration::from_secs(10))?;

    // Wait for BetaPC to appear and its projects snapshot to arrive.
    app.wait_for("id:machine-chip")?;
    app.wait_for("text:Full agent \u{00b7} routes to the best computer")?;
    app.wait_until("BetaPC projects arrived", Duration::from_secs(10), |s| {
        s.count("label:Work in Icebow").unwrap_or(0) == 2
    })?;

    // Pick Icebow on This Mac, then switch machines via the machine chip: BetaPC also has Icebow,
    // so Icebow stays selected instead of resetting to No project.
    app.press("label:/^Where: /")?;
    app.wait_for("label:/^Icebow(, chosen)?$/")?;
    app.press("label:/^Icebow(, chosen)?$/")?;
    app.wait_for("label:Where: Icebow")?;
    app.wait_for("label:Machine: This Mac")?;

    app.press("id:machine-chip")?;
    app.wait_for("label:BetaPC")?;
    app.press("label:BetaPC")?;
    app.wait_for("label:Machine: BetaPC")?;
    app.wait_for("label:Where: Icebow")?;

    // Switching back to This Mac keeps Icebow too.
    app.press("id:machine-chip")?;
    app.wait_for("label:This Mac")?;
    app.press("label:This Mac")?;
    app.wait_for("label:Machine: This Mac")?;
    app.wait_for("label:Where: Icebow")?;

    // Pick MacOnly on This Mac, then switch to BetaPC (which doesn't have MacOnly):
    // falls back to No project.
    app.press("label:Where: Icebow")?;
    app.wait_for("label:/^MacOnly(, chosen)?$/")?;
    app.press("label:/^MacOnly(, chosen)?$/")?;
    app.wait_for("label:Where: MacOnly")?;

    app.press("id:machine-chip")?;
    app.wait_for("label:BetaPC")?;
    app.press("label:BetaPC")?;
    app.wait_for("label:Machine: BetaPC")?;
    app.wait_for("label:Where: No project")?;

    // Tapping the No project row while Icebow is selected on This Mac enters No project with
    // auto-routing, and the machine chip can then pin BetaPC.
    app.press("id:machine-chip")?;
    app.wait_for("label:/^This Mac(, chosen)?$/")?;
    app.press("label:/^This Mac(, chosen)?$/")?;
    app.press("label:/^Where: /")?;
    app.wait_for("label:/^Icebow(, chosen)?$/")?;
    app.press("label:/^Icebow(, chosen)?$/")?;
    app.wait_for("label:Where: Icebow")?;
    app.press("id:just-chat-row")?;
    app.wait_for("label:Where: No project")?;
    app.wait_for("label:/^Machine: Auto/")?;
    app.press("id:machine-chip")?;
    app.wait_for("label:/^BetaPC$/")?;
    app.press("label:/^BetaPC$/")?;
    app.wait_for("label:Machine: BetaPC")?;
    app.wait_for("label:Where: No project")?;

    drop(app);
    drop(host_b);
    drop(host_a);
    let _ = std::fs::remove_dir_all(&home_b);
    Ok(())
}
