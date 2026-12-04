use super::*;

#[test]
fn welcome_walks_through_all_steps_and_imports_sessions() -> Result<(), String> {
    let bench = Bench::new("welcome-steps");
    std::fs::write(bench.home.join("prefs"), "").unwrap();
    let apps = std::env::temp_dir().join(format!("mf-welcome-apps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&apps);
    let project = apps.join("code").join("tide-tables");
    std::fs::create_dir_all(&project).unwrap();
    let claude_dir = apps.join(".claude").join("projects").join(project.to_string_lossy().replace('/', "-"));
    std::fs::create_dir_all(&claude_dir).unwrap();
    let claude_file = claude_dir.join("t1.jsonl");
    std::fs::write(
        &claude_file,
        format!(
            concat!(
                "{{\"type\":\"ai-title\",\"aiTitle\":\"Fix the flaky tide test\"}}\n",
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"entrypoint\":\"cli\",\"timestamp\":\"2026-12-03T09:00:00.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"Why does the tide test flake?\"}}}}\n",
                "{{\"type\":\"assistant\",\"timestamp\":\"2026-12-03T09:01:00.000Z\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"A race in setup.\"}}]}}}}\n",
            ),
            project.display()
        ),
    )
    .unwrap();
    let then = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&claude_file).unwrap().set_modified(then).unwrap();
    unsafe { std::env::set_var("GANNET_AGENT_HISTORY", &apps) };
    let _host = bench.host(5);
    let mut app = bench.mac(1100.0);
    app.wait_for("Your agents")?;
    app.press("id:welcome-skip")?;
    app.wait_for("Pick up where you left off")?;
    app.wait_for("text:/^Bring in 1 session$/")?;
    app.press("id:welcome-go")?;
    app.wait_for("Let agents do more")?;
    app.press("id:welcome-go")?;
    app.wait_for("Take it with you")?;
    app.press("id:welcome-go")?;
    app.wait_for("text:/^Settled$/")?;
    unsafe { std::env::remove_var("GANNET_AGENT_HISTORY") };
    let _ = std::fs::remove_dir_all(&apps);
    Ok(())
}
