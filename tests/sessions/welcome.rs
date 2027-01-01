use super::*;

fn write_claude_session(
    apps: &std::path::Path,
    slug: &str,
    id: &str,
    cwd: &std::path::Path,
    title: &str,
    prompt: &str,
) {
    let claude_dir = apps.join(".claude").join("projects").join(slug);
    std::fs::create_dir_all(&claude_dir).unwrap();
    let claude_file = claude_dir.join(format!("{id}.jsonl"));
    let lines = [
        serde_json::json!({ "type": "ai-title", "aiTitle": title }).to_string(),
        serde_json::json!({
            "type": "user",
            "cwd": cwd.to_string_lossy(),
            "entrypoint": "cli",
            "timestamp": "2026-12-03T09:00:00.000Z",
            "message": { "role": "user", "content": prompt },
        })
        .to_string(),
        serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-12-03T09:01:00.000Z",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "A race in setup." }] },
        })
        .to_string(),
    ];
    std::fs::write(&claude_file, format!("{}\n", lines.join("\n"))).unwrap();
    let then = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&claude_file).unwrap().set_modified(then).unwrap();
}

#[test]
fn first_launch_keeps_the_computer_choice_until_answered() -> Result<(), String> {
    let bench = Bench::new("welcome-role");
    std::fs::remove_file(bench.home.join("prefs")).unwrap();
    {
        let mut app = bench.mac(1200.0);
        app.wait_for("id:On this computer")?;
    }
    let mut app = bench.mac(1200.0);
    app.wait_for("id:On another computer")?;
    app.press("id:On another computer")?;
    app.wait_for("Pair with your computer")?;
    Ok(())
}

#[test]
fn welcome_walks_through_all_steps_and_imports_sessions() -> Result<(), String> {
    let mut bench = Bench::new("welcome-steps");
    std::fs::write(bench.home.join("prefs"), "local_host=on\n").unwrap();
    let apps = bench.home.with_extension("apps");
    let _ = std::fs::remove_dir_all(&apps);
    let project = apps.join("code").join("tide-tables");
    std::fs::create_dir_all(&project).unwrap();
    write_claude_session(
        &apps,
        &project.to_string_lossy().replace(['/', '\\', ':'], "-"),
        "t1",
        &project,
        "Fix the flaky tide test",
        "Why does the tide test flake?",
    );
    bench.use_agent_history(&apps);
    let _host = bench.host(5);
    let mut app = bench.mac(1100.0);
    app.wait_for("Your agents")?;
    let marker = |app: &Headless| app.screen().layout("id:welcome-current").unwrap().unwrap().bounds.origin.x;
    let first = marker(&app);
    app.press("id:welcome-skip")?;
    app.wait_for("Pick up where you left off")?;
    assert!(marker(&app) > first, "skipping a step should advance the guide");
    app.wait_for("text:/^1 session in 1 folder/")?;
    app.wait_for("text:/^Bring in 1 session$/")?;
    app.press("id:welcome-go")?;
    app.wait_for("What are you working on?")?;
    app.wait_for("text:/^tide-tables$/")?;
    app.wait_for("text:/^Continue$/")?;
    app.press("id:welcome-go")?;
    app.wait_for("Choose what agents may do")?;
    app.press("id:welcome-go")?;
    app.wait_for("Take it with you")?;
    app.wait_for("id:welcome-download")?;
    app.press("id:welcome-go")?;
    app.wait_for("text:/^Settled$/")?;
    let _ = std::fs::remove_dir_all(&apps);
    Ok(())
}

#[test]
fn settings_import_brings_in_sessions_inline_without_adding_hidden_repos() -> Result<(), String> {
    let mut bench = Bench::new("settings-import");
    let apps = bench.home.with_extension("apps");
    let _ = std::fs::remove_dir_all(&apps);
    let project = apps.join("code").join("tide-tables");
    let hidden = apps.join(".codex").join("worktrees").join("w1").join("scratch");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&hidden).unwrap();
    write_claude_session(&apps, "-tide", "t1", &project, "Fix the flaky tide test", "Why does the tide test flake?");
    write_claude_session(&apps, "-scratch", "t2", &hidden, "Inspect worktree", "Check generated worktree");
    bench.use_agent_history(&apps);
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("id:settings >> text:/^Sessions$/")?;
    app.press("id:settings >> text:/^Sessions$/")?;
    app.wait_for("text:/^Import 2 sessions$/")?;
    app.press("id:settings-import-go")?;
    app.wait_for("Imported 2 sessions. No other unimported sessions in that time.")?;
    app.press("id:settings >> text:/^Projects$/")?;
    app.wait_for("text:/^tide-tables$/")?;
    assert_eq!(app.screen().count("text:/^scratch$/")?, 0, "hidden ~/.xxx folder must not be added as a project");
    app.press("label:Close Settings")?;
    app.wait_for("text:/^Settled$/")?;
    let _ = std::fs::remove_dir_all(&apps);
    Ok(())
}
