use super::*;

#[test]
fn a_project_is_ticked_in_the_line_and_the_session_runs_in_it() -> Result<(), String> {
    let bench = Bench::new("place");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    app.wait_for("label:Where: No folder")?;
    bench.project("storefront");
    app.press("label:Where: No folder")?;
    app.press("label:storefront")?;
    app.wait_for("label:storefront, chosen")?;
    app.wait_for("label:Where: storefront")?;
    done_choosing(&mut app)?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in storefront")?;
    assert_eq!(app.screen().count("text:No folder")?, 0);
    Ok(())
}

#[test]
fn the_line_names_the_branch_of_the_folder_chosen_and_follows_it_when_switched() -> Result<(), String> {
    let bench = Bench::new("branch");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for("label:Where: tide-tables, branch main")?;
    done_choosing(&mut app)?;
    git(&bench.home.join("code/tide-tables"), &["switch", "--quiet", "-c", "tide-fix"]);
    app.wait_for("label:Where: tide-tables, branch tide-fix")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("label:Runs in tide-tables, branch tide-fix")?;
    Ok(())
}

#[test]
fn a_session_in_a_worktree_shows_the_branch_it_is_on_once_it_is_renamed_there() -> Result<(), String> {
    let bench = Bench::new("renamed");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.press("label:tide-tables")?;
    app.wait_for("label:Where: tide-tables, branch main")?;
    done_choosing(&mut app)?;
    app.press("text:Worktree")?;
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
    app.press("label:Where: No folder")?;
    app.wait_for("label:storefront")?;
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
    app.press("label:Where: No folder")?;
    app.wait_for("label:notes")?;
    app.press("text:/^Add a folder/")?;
    app.wait_for("Choose a folder")?;
    app.wait_for("text:/^Home$/")?;
    app.press("text:/^code$/")?;
    app.wait_for("text:/^tide-tables$/")?;
    app.wait_for("A project already")?;
    app.press("text:/^tide-tables$/")?;
    app.wait_for("No folders in here.")?;
    app.press("label:Back")?;
    app.wait_for("text:/^notes$/")?;
    app.press("text:/^tide-tables$/")?;
    app.wait_for("text:/^Add tide-tables$/")?;
    app.press("text:/^Add tide-tables$/")?;
    app.wait_for("label:tide-tables, chosen")?;
    app.wait_for("label:Where: tide-tables")?;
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
    app.wait_for("Nothing is running")?;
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
