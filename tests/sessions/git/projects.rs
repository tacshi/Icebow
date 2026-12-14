use crate::*;

#[test]
fn a_project_is_ticked_in_the_line_and_the_session_runs_in_it() -> Result<(), String> {
    let bench = Bench::new("place");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    app.wait_for("label:Where: Just chat")?;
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
fn projects_whose_names_give_the_same_hue_wear_colours_of_their_own_on_a_computer_and_a_phone() -> Result<(), String> {
    let bench = Bench::new("hues");
    let _host = bench.host(5);
    bench.project("Alton");
    bench.project("Leaflet");
    let (alton, leaflet) = marks(&mut bench.mac(COLUMN))?;
    assert_ne!(alton, leaflet, "Alton's mark and Leaflet's wear different colours");
    assert_eq!(marks(&mut bench.touch(PHONE))?, (alton, leaflet), "a phone shows them in the same colours");
    Ok(())
}

/// The colours of the letters of Alton's mark and of Leaflet's, in the Line's list of where to work.
fn marks(app: &mut Headless) -> Result<(u32, u32), String> {
    app.wait_for("Nothing here yet")?;
    compose(app)?;
    app.wait_for("label:/^Where: /")?;
    app.press("label:/^Where: /")?;
    app.wait_for("label:/^Alton/")?;
    app.wait_for("label:/^Leaflet/")?;
    let screen = app.screen();
    let letters = |of: &str| screen.span_style(&format!("text:/^{of}$/ >> nth=0")).map(|style| style.color.0);
    Ok((letters("Al")?, letters("Le")?))
}

#[test]
fn the_line_names_the_branch_of_the_folder_chosen_and_follows_it_when_switched() -> Result<(), String> {
    let bench = Bench::new("branch");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: Just chat")?;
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
    app.press("label:Where: Just chat")?;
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
    app.wait_for("label:/^Runs in tide-tables, branch w[0-9]+$/")?;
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
    let _told = Told::that(&[("ALTON_GH", gh.as_os_str())]);
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let folder = bench.home.join("code/tide-tables");
    git(&folder, &["branch", "tide-fix"]);
    git(&folder, &["branch", "harbour-lights"]);
    std::fs::write(folder.join(".git/fake-open-pr"), "tide-fix").unwrap();
    app.press("label:Where: Just chat")?;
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
    app.press("label:Where: Just chat")?;
    app.press("label:tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    app.press_key("Escape")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:/^Runs in tide-tables, branch w[0-9]+$/")?;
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
    app.press("label:Where: Just chat")?;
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
    std::fs::write(folder.join("alton.json"), config.to_string()).unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["branch", "tide-fix"]);
    bench.project("tide-tables");
    app.press("label:Where: Just chat")?;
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
fn goals_start_a_linked_session_from_the_inbox() -> Result<(), String> {
    let bench = Bench::new("goal-inbox");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.project("storefront");
    app.wait_for("id:goals")?;
    app.press("id:goals")?;
    app.press("id:new-goal")?;
    app.type_text("label:New goal", "Ship storefront")?;
    app.press("Save")?;
    app.wait_for("id:run-goal")?;
    app.wait_for("text:Ship storefront")?;
    app.press("id:goal-session")?;
    app.wait_for("Goal · Ship storefront · Unlink")?;
    say(&mut app, "Review the changes")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("Goal · Ship storefront · Open")?;
    app.wait_for("id:session-goal-context")?;
    Ok(())
}

#[test]
fn goals_on_phone_can_be_completed_without_bookkeeping() -> Result<(), String> {
    let bench = Bench::new("goals-phone");
    let _host = bench.host(5);
    bench.project("storefront");
    alton_client::ask_once(
        &bench.home,
        alton_proto::Call::EditGoal {
            project: alton_proto::ProjectId("p1".into()),
            id: 0,
            edit: alton_proto::GoalEdit::Create("Launch".into()),
        },
    )
    .unwrap();
    let mut app = bench.touch(PHONE);
    app.wait_for("id:goals")?;
    app.press("id:goals")?;
    app.press("Open · Launch")?;
    app.press("Edit goal")?;
    app.type_text("label:Objective", "Release checkout")?;
    app.press("Save")?;
    app.wait_for("text:Release checkout")?;
    assert_eq!(app.screen().count("label:Link or unlink sessions")?, 0);
    app.press("Complete goal")?;
    app.wait_for("id:complete-goal-dialog")?;
    app.wait_for("text:Complete \u{201c}Launch\u{201d}?")?;
    app.press("id:cancel-complete-goal")?;
    app.wait_for_gone("id:complete-goal-dialog", GONE)?;
    assert_eq!(app.screen().count("Reopen goal")?, 0);
    app.press("Complete goal")?;
    app.wait_for("id:confirm-complete-goal")?;
    app.press("id:confirm-complete-goal")?;
    app.wait_for_gone("id:complete-goal-dialog", GONE)?;
    app.wait_for("Reopen goal")?;
    app.press("Reopen goal")?;
    app.wait_for("Complete goal")
}

#[test]
fn goals_choose_one_project_before_showing_the_title_field() -> Result<(), String> {
    let bench = Bench::new("goal-picker");
    let _host = bench.host(5);
    bench.project("storefront");
    bench.project("billing");
    let mut app = bench.mac(PANES);
    app.wait_for("id:goals")?;
    app.press("id:goals")?;
    app.press("id:new-goal")?;
    app.press("id:goal-project-picker >> text:billing")?;
    app.wait_for("label:New goal")?;
    assert_eq!(app.screen().count("label:New goal")?, 1);
    app.type_text("label:New goal", "Invoices")?;
    app.press("Save")?;
    app.wait_for("text:All goals")?;
    app.wait_for("text:Invoices")?;
    app.press("Edit goal")?;
    app.press("Delete goal")?;
    app.press("Confirm delete goal")?;
    app.wait_for("id:new-goal")
}

#[test]
fn goals_project_picker_sorts_by_recent_activity_and_filters_with_search() -> Result<(), String> {
    let bench = Bench::new("goal-picker-search");
    let _host = bench.host(5);
    bench.project("alpha-older");
    bench.project("beta-mid");
    bench.project("gamma-added-last");
    let mut app = bench.mac(PANES);
    app.wait_for("id:goals")?;

    // Start a session in `alpha-older` so its recent activity beats the later-added projects.
    app.press("label:Work in alpha-older")?;
    say(&mut app, "Check status")?;
    app.wait_for("text:/^Nothing was done/")?;

    app.press("id:goals")?;
    app.press("id:new-goal")?;
    app.wait_for("id:goal-project-search")?;
    app.wait_for("id:goal-project-picker >> text:alpha-older")?;
    app.wait_for("id:goal-project-picker >> text:beta-mid")?;
    app.wait_for("id:goal-project-picker >> text:gamma-added-last")?;

    let alpha_y =
        app.screen().layout("id:goal-project-picker >> text:alpha-older")?.ok_or("missing alpha")?.bounds.origin.y.0;
    let beta_y =
        app.screen().layout("id:goal-project-picker >> text:beta-mid")?.ok_or("missing beta")?.bounds.origin.y.0;
    let gamma_y = app
        .screen()
        .layout("id:goal-project-picker >> text:gamma-added-last")?
        .ok_or("missing gamma")?
        .bounds
        .origin
        .y
        .0;
    assert!(
        alpha_y < gamma_y && alpha_y < beta_y,
        "recently active project should sort first (alpha={alpha_y}, gamma={gamma_y}, beta={beta_y})"
    );

    // Search narrows the list and supports empty state.
    app.type_text("id:goal-project-search", "beta")?;
    app.wait_for("id:goal-project-picker >> text:beta-mid")?;
    app.wait_for_gone("id:goal-project-picker >> text:alpha-older", GONE)?;
    app.wait_for_gone("id:goal-project-picker >> text:gamma-added-last", GONE)?;

    app.press("label:Clear search")?;
    app.wait_for("id:goal-project-picker >> text:alpha-older")?;

    app.type_text("id:goal-project-search", "zzzz-missing")?;
    app.wait_for("text:No matching projects")?;

    // Filtering and pressing Enter selects the top matching project.
    app.press("label:Clear search")?;
    app.type_text("id:goal-project-search", "gamma")?;
    app.wait_for("id:goal-project-picker >> text:gamma-added-last")?;
    app.press_key("Enter")?;
    app.wait_for("label:New goal")?;
    app.wait_for("id:goals-board >> text:gamma-added-last")?;
    Ok(())
}

#[test]
fn orchestration_starts_from_a_goal_on_phone() -> Result<(), String> {
    let bench = Bench::new("goal-run");
    let _host = bench.host_with_agent();
    bench.project("storefront");
    alton_client::ask_once(
        &bench.home,
        alton_proto::Call::EditGoal {
            project: alton_proto::ProjectId("p1".into()),
            id: 0,
            edit: alton_proto::GoalEdit::Create("Review checkout".into()),
        },
    )
    .unwrap();
    let mut app = bench.touch(PHONE);
    app.wait_for("id:goals")?;
    app.press("id:goals")?;
    app.press("Open · Review checkout")?;
    app.press("id:run-goal")?;
    app.wait_for("Coordinate · Review checkout · Unlink")?;
    assert_eq!(app.screen().count("text:/Looked\\./")?, 0);
    say(&mut app, "Inspect checkout before editing")?;
    app.wait_for("Goal · Review checkout · Open")?;
    app.wait_for("text:/Looked\\./")
}

#[test]
fn goal_opens_detail_after_save_and_starts_without_context() -> Result<(), String> {
    let bench = Bench::new("goal-save-and-start-empty");
    let _host = bench.host_with_agent();
    bench.project("storefront");
    let mut app = bench.mac(PANES);
    app.wait_for("id:goals")?;
    app.press("id:goals")?;
    app.press("id:new-goal")?;
    app.type_text("label:New goal", "Decouple TV remote")?;
    app.press("Save")?;
    // Directly lands on the Goal detail view rather than returning to the list.
    app.wait_for("text:All goals")?;
    app.wait_for("id:run-goal")?;
    app.press("id:run-goal")?;
    app.wait_for("Coordinate · Decouple TV remote · Unlink")?;
    // Send is enabled without typing extra context and starts the lead session directly.
    app.press("label:Send")?;
    app.wait_for("Goal · Decouple TV remote · Open")?;
    app.wait_for("text:/Looked\\./")?;

    // The goal appears once in the sidebar inbox without duplicating its linked lead session,
    // expands to reveal the nested lead row on toggle, and opens Goal Detail from the context bar.
    app.wait_for("id:inbox >> id:goal-1")?;
    assert_eq!(
        app.screen().count("id:inbox >> id:session-w1")?,
        0,
        "lead session should nest under collapsed goal rather than duplicate at top level"
    );
    app.press("id:inbox >> id:goal-1-toggle")?;
    app.wait_for("id:inbox >> id:session-w1")?;
    app.press("id:session-goal-context")?;
    app.wait_for("id:goal-detail")?;
    app.press("Complete goal")?;
    app.wait_for("id:confirm-complete-goal")?;
    app.press("id:confirm-complete-goal")?;
    app.wait_for_gone("id:complete-goal-dialog", GONE)?;
    app.wait_for("Reopen goal")
}

#[test]
fn goal_detail_card_updates_in_place_without_remounting_on_session_and_goal_changes() -> Result<(), String> {
    let bench = Bench::new("goal-card-stable");
    let _host = bench.host_with_agent();
    bench.project("storefront");
    let mut app = bench.mac(PANES);
    app.wait_for("id:goals")?;
    app.press("id:goals")?;
    app.press("id:new-goal")?;
    app.type_text("label:New goal", "Decouple TV remote")?;
    app.press("Save")?;
    app.wait_for("id:goal-detail")?;

    // Start a linked lead session, then reopen Goal Detail so the card stays open while live turns run.
    app.press("id:run-goal")?;
    app.wait_for("Coordinate · Decouple TV remote · Unlink")?;
    app.press("label:Send")?;
    app.wait_for("text:/Looked\\./")?;
    app.press("id:session-goal-context")?;
    app.wait_for("id:goal-detail")?;
    app.wait_for("id:goal-detail >> text:/^Lead$/")?;

    let card_id = app.screen().id("id:goal-detail")?;

    // Arm inline delete confirmation so we also prove local editor state survives updates.
    app.press("id:goal-detail >> label:Edit goal")?;
    app.press("id:goal-detail >> text:/^Delete goal$/")?;
    app.wait_for("id:goal-detail >> text:/^Confirm delete goal$/")?;

    // Drive live session activity on the linked lead session while Goal Detail stays open.
    alton_client::ask_once(
        &bench.home,
        alton_proto::Call::Send(alton_proto::Saying {
            session: Some(alton_proto::SessionId("w1".into())),
            text: "Make a plan and go slow".into(),
            ..Default::default()
        }),
    )?;
    app.wait_for("id:goal-detail >> text:/^Working$/")?;
    assert_eq!(
        app.screen().id("id:goal-detail")?,
        card_id,
        "goal detail card must not remount (and replay its entrance) while linked session is working"
    );
    alton_client::ask_once(&bench.home, alton_proto::Call::Stop { session: alton_proto::SessionId("w1".into()) })?;
    app.wait_for("id:goal-detail >> text:/^Stopped$/")?;

    assert_eq!(
        app.screen().id("id:goal-detail")?,
        card_id,
        "goal detail card must not remount (and replay its entrance) when linked sessions update"
    );
    assert_eq!(
        app.screen().count("id:goal-detail >> text:/^Confirm delete goal$/")?,
        1,
        "inline edit state stays intact while sessions update"
    );

    // Goal edits (objective, complete, reopen) also update the card in place without remounting.
    alton_client::ask_once(
        &bench.home,
        alton_proto::Call::EditGoal {
            project: alton_proto::ProjectId("p1".into()),
            id: 1,
            edit: alton_proto::GoalEdit::Objective("Extract into a plugin".into()),
        },
    )
    .unwrap();
    app.wait_for("id:goal-detail >> text:Extract into a plugin")?;
    assert_eq!(app.screen().id("id:goal-detail")?, card_id);

    app.press("id:goal-detail >> label:Complete goal")?;
    app.wait_for("id:confirm-complete-goal")?;
    app.press("id:confirm-complete-goal")?;
    app.wait_for_gone("id:complete-goal-dialog", GONE)?;
    app.wait_for("id:goal-detail >> text:Reopen goal")?;
    assert_eq!(app.screen().id("id:goal-detail")?, card_id);

    app.press("id:goal-detail >> label:Reopen goal")?;
    app.wait_for("id:goal-detail >> id:run-goal")?;
    assert_eq!(app.screen().id("id:goal-detail")?, card_id);
    Ok(())
}

#[test]
fn switching_machines_keeps_a_shared_project_and_falls_back_to_just_chat() -> Result<(), String> {
    let bench_a = Bench::new("switch-proj-a");
    let home_b = std::env::temp_dir().join(format!("mf-app-switch-proj-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home_b);
    std::fs::create_dir_all(&home_b).unwrap();
    std::fs::write(home_b.join("prefs"), "welcomed=role,agents,history,permissions,phone\n").unwrap();

    let host_a = altond::start(Config {
        home: bench_a.home.clone(),
        pace: Duration::from_millis(5),
        agent: None,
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
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();

    let wait_call = |home: &std::path::Path, call: alton_proto::Call| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match alton_client::ask_once(home, call.clone()) {
                Ok(v) => return v,
                Err(_) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                Err(why) => panic!("host call failed: {why}"),
            }
        }
    };
    wait_call(&bench_a.home, alton_proto::Call::Set { key: "name".into(), value: "AlphaMac".into() });
    wait_call(&home_b, alton_proto::Call::Set { key: "name".into(), value: "BetaPC".into() });

    let mac_alton = bench_a.home.join("code/Alton");
    let mac_only = bench_a.home.join("code/MacOnly");
    let pc_alton = home_b.join("code/Alton");
    for folder in [&mac_alton, &mac_only, &pc_alton] {
        std::fs::create_dir_all(folder).unwrap();
    }
    wait_call(&bench_a.home, alton_proto::Call::AddProject { path: mac_alton.to_string_lossy().into_owned() });
    wait_call(&bench_a.home, alton_proto::Call::AddProject { path: mac_only.to_string_lossy().into_owned() });
    wait_call(&home_b, alton_proto::Call::AddProject { path: pc_alton.to_string_lossy().into_owned() });

    let pair = wait_call(&home_b, alton_proto::Call::Invite {});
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
    app.wait_for("label:/^Just chat on BetaPC/")?;
    app.wait_until("BetaPC projects arrived", Duration::from_secs(10), |s| {
        s.count("label:Work in Alton").unwrap_or(0) == 2
    })?;

    // Pick Alton on This Mac, then switch machines via the machine chip: BetaPC also has Alton,
    // so Alton stays selected instead of resetting to Just chat.
    app.press("label:/^Where: /")?;
    app.wait_for("label:/^Alton(, chosen)?$/")?;
    app.press("label:/^Alton(, chosen)?$/")?;
    app.wait_for("label:Where: Alton")?;
    app.wait_for("label:Machine: This Mac")?;

    app.press("id:machine-chip")?;
    app.wait_for("label:BetaPC")?;
    app.press("label:BetaPC")?;
    app.wait_for("label:Machine: BetaPC")?;
    app.wait_for("label:Where: Alton")?;

    // Switching back to This Mac keeps Alton too.
    app.press("id:machine-chip")?;
    app.wait_for("label:This Mac")?;
    app.press("label:This Mac")?;
    app.wait_for("label:Machine: This Mac")?;
    app.wait_for("label:Where: Alton")?;

    // Pick MacOnly on This Mac, then switch to BetaPC (which doesn't have MacOnly):
    // falls back to Just chat.
    app.press("label:Where: Alton")?;
    app.wait_for("label:/^MacOnly(, chosen)?$/")?;
    app.press("label:/^MacOnly(, chosen)?$/")?;
    app.wait_for("label:Where: MacOnly")?;

    app.press("id:machine-chip")?;
    app.wait_for("label:BetaPC")?;
    app.press("label:BetaPC")?;
    app.wait_for("label:Machine: BetaPC")?;
    app.wait_for("label:Where: Just chat")?;

    // Tapping BetaPC's Just chat inline pill while Alton is selected on This Mac still explicitly
    // switches to Just chat on BetaPC.
    app.press("id:machine-chip")?;
    app.wait_for("label:This Mac")?;
    app.press("label:This Mac")?;
    app.press("label:/^Where: /")?;
    app.wait_for("label:/^Alton(, chosen)?$/")?;
    app.press("label:/^Alton(, chosen)?$/")?;
    app.wait_for("label:Where: Alton")?;
    app.press("label:/^Just chat on BetaPC/")?;
    app.wait_for("label:Machine: BetaPC")?;
    app.wait_for("label:Where: Just chat")?;

    drop(app);
    drop(host_b);
    drop(host_a);
    let _ = std::fs::remove_dir_all(&home_b);
    Ok(())
}
