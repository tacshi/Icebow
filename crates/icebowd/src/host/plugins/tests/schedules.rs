use icebow_proto::{RunOutcome, Schedule};

use super::*;
use crate::store::NewScheduleRun;

fn write(dir: &Path, manifest: &Value) {
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/digest.md"), "Write the weekly digest.\n").unwrap();
    std::fs::write(dir.join(MANIFEST_FILE), manifest.to_string()).unwrap();
}

fn manifest(sessions: Value) -> Value {
    json!({
        "id": "planner",
        "name": "Planner",
        "tier": "declarative",
        "inject": ["schedules"],
        "scheduled_sessions": sessions,
    })
}

fn on_of(mgr: &PluginManager) -> Vec<(String, bool)> {
    let kept = mgr.book.of("planner").unwrap();
    let mut kept: Vec<_> = kept.into_iter().map(|one| (one.plugin.unwrap().key, !one.paused)).collect();
    kept.sort();
    kept
}

async fn call(mgr: &PluginManager, method: &str, params: Value) -> Value {
    let ctx = mgr.get_slot("planner").unwrap().build_host_context(&mgr.bridge, &mgr.triggers);
    subprocess::handle_host_request_async(&ctx, &json!({ "id": 1, "method": method, "params": params })).await.unwrap()
}

#[tokio::test]
async fn schedules_come_and_go_with_their_plugin() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-schedules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mgr, shared) = open_manager(&tmp.join("home"), Arc::new(FakeBridge::default()));
    let source = tmp.join("source");
    let triage = json!({ "id": "triage", "title": "Triage", "request": "Triage new issues", "time": "09:00" });
    write(&source, &manifest(json!([triage])));
    mgr.add_from_dir(&source).await.unwrap();
    assert_eq!(on_of(&mgr), [("triage".to_owned(), true)], "the person added it with the plugin");
    assert_eq!(mgr.schedule_standing("planner"), KeeperState::On);

    let digest = json!({ "id": "digest", "prompt": "prompts/digest.md", "time": "16:00", "days": ["fri"] });
    write(&source, &manifest(json!([triage, digest])));
    mgr.add_from_dir(&source).await.unwrap();
    assert_eq!(on_of(&mgr), [("digest".to_owned(), false), ("triage".to_owned(), true)]);
    assert_eq!(mgr.book.one("planner:digest").unwrap().text, "Write the weekly digest.");

    mgr.set_enabled("planner", false).await.unwrap();
    assert_eq!(mgr.schedule_standing("planner"), KeeperState::Off);
    assert_eq!(on_of(&mgr).len(), 2, "they rest with the plugin");
    // An update while it is off: what it no longer has goes at once, and what it adds waits.
    let recap = json!({ "id": "recap", "request": "Recap", "time": "18:00" });
    write(&source, &manifest(json!([triage, recap])));
    mgr.install_from_dir_inner(&source, PluginSource::Custom, false, None, true).await.unwrap();
    assert_eq!(on_of(&mgr), [("triage".to_owned(), true)]);
    mgr.set_enabled("planner", true).await.unwrap();
    assert_eq!(on_of(&mgr), [("recap".to_owned(), false), ("triage".to_owned(), true)]);

    let run = NewScheduleRun {
        schedule_id: "planner:triage",
        session_id: None,
        begun_ms: 1,
        ended_ms: Some(2),
        outcome: RunOutcome::Quiet,
        detail: "",
        summary: "Nothing new",
        commit_sha: "",
    };
    shared.store().record_schedule_run(&run).unwrap();
    mgr.remove("planner").await.unwrap();
    assert!(on_of(&mgr).is_empty() && mgr.book.runs("planner:triage", None).unwrap().is_empty());
    assert_eq!(mgr.schedule_standing("planner"), KeeperState::Gone);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn schedules_run_on_the_one_computer_that_has_them() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-schedules-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mgr, _) = open_manager(&tmp.join("home"), Arc::new(FakeBridge::default()));
    mgr.set_test_host_id("here");
    let source = tmp.join("source");
    write(&source, &manifest(json!([])));
    mgr.install_from_dir_inner(&source, PluginSource::Custom, true, None, true).await.unwrap();
    assert_eq!(mgr.schedule_standing("planner"), KeeperState::On);
    mgr.set_schedule_host("planner", "there").unwrap();
    assert_eq!(mgr.schedule_standing("planner"), KeeperState::Elsewhere);
    mgr.set_enabled("planner", false).await.unwrap();
    assert_eq!(mgr.schedule_standing("planner"), KeeperState::Elsewhere, "only the other lists them");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_running_plugin_keeps_schedules_that_the_person_turns_on() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-schedules-calls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mgr, _) = open_manager(&tmp.join("home"), Arc::new(FakeBridge::default()));
    let source = tmp.join("source");
    let triage = json!({ "id": "triage", "request": "Triage new issues", "time": "09:00" });
    write(&source, &manifest(json!([triage])));
    mgr.add_from_dir(&source).await.unwrap();

    let report = json!({ "id": "report", "title": "Report", "request": "Report", "time": ":30", "every_hours": 2 });
    let set = call(&mgr, "schedules.set", report.clone()).await;
    assert_eq!((&set["result"]["id"], &set["result"]["on"]), (&json!("report"), &json!(false)), "{set}");
    let why = |answer: Value| answer["error"]["message"].as_str().unwrap_or_default().to_owned();
    assert!(why(call(&mgr, "schedules.start", json!({ "id": "report" })).await).contains("is off"));
    assert!(why(call(&mgr, "schedules.set", triage).await).contains("comes with the plugin"));
    for (word, value) in [("paused", json!(false)), ("model", json!("opus")), ("gate_command", json!("true"))] {
        let mut asked = report.clone();
        asked[word] = value;
        assert!(!why(call(&mgr, "schedules.set", asked).await).is_empty(), "{word} is not the plugin's to set");
    }
    assert!(why(call(&mgr, "schedules.set", json!({ "id": "x", "request": "X", "time": "9" })).await).contains("time"));

    let kept = mgr.book.one("planner:report").unwrap();
    mgr.book.save(Schedule { paused: false, ..kept }).unwrap();
    let listed = call(&mgr, "schedules.list", json!({})).await;
    let listed = listed["result"]["schedules"].as_array().unwrap().clone();
    assert!(listed.iter().all(|one| one["on"] == true && one["runs"] == json!([])), "{listed:?}");
    assert!(listed.iter().all(|one| one["runs_here"] == true), "{listed:?}");
    // The person turned it on: starting it goes on to the host, which this bridge has none of.
    assert!(why(call(&mgr, "schedules.start", json!({ "id": "report" })).await).contains("unavailable"));
    let mut rewritten = report.clone();
    rewritten["request"] = json!("Do something else");
    assert_eq!(call(&mgr, "schedules.set", rewritten).await["result"]["on"], false, "they have not seen this one");
    assert!(why(call(&mgr, "schedules.start", json!({ "id": "report" })).await).contains("is off"));
    assert_eq!(call(&mgr, "schedules.remove", json!({ "id": "report" })).await["result"]["removed"], true);

    write(&source, &json!({ "id": "planner", "name": "Planner", "tier": "declarative" }));
    mgr.add_from_dir(&source).await.unwrap();
    assert!(on_of(&mgr).is_empty(), "a plugin that no longer asks for schedules keeps none");
    assert!(why(call(&mgr, "schedules.list", json!({})).await).contains("not declared"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn an_update_warns_of_schedules_it_adds_and_changes_and_not_of_a_new_name() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-schedules-warnings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let load = |name: &str, sessions: Value| {
        let mut manifest = manifest(sessions);
        manifest["name"] = json!(name);
        write(&tmp, &manifest);
        PluginManifest::load(&tmp).unwrap()
    };
    let triage = json!({ "id": "triage", "request": "Triage", "time": "09:00" });
    let prev = load("Planner", json!([triage]));
    let warn = |next: &PluginManifest| super::super::updates::compute_update_warnings(&prev, next, false).join("\n");
    assert_eq!(warn(&load("Day planner", json!([triage]))), "");
    let told = warn(&load("Day planner", json!([{ "id": "triage", "request": "Triage it all", "time": "09:00" }])));
    assert!(told.contains("Changes a scheduled session") && !told.contains("Adds"), "{told}");
    let told = warn(&load("Planner", json!([triage, { "id": "recap", "request": "Recap", "time": "18:00" }])));
    assert!(told.contains("Adds a scheduled session") && !told.contains("Changes"), "{told}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn a_manifest_with_a_schedule_it_cannot_ship_is_refused() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-schedules-manifest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let why = |manifest: Value| {
        write(&tmp, &manifest);
        format!("{:#}", PluginManifest::load(&tmp).unwrap_err())
    };
    let with = |more: Value| {
        let mut session = json!({ "id": "triage", "request": "Triage", "time": "09:00" });
        session.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        manifest(json!([session]))
    };
    let mut undeclared = with(json!({}));
    undeclared["inject"] = json!([]);
    assert!(why(undeclared).contains("`inject`"));
    assert!(why(with(json!({ "id": "Not a slug" }))).contains("`id`"));
    assert!(why(with(json!({ "request": "" }))).contains("Say what the agent should do"));
    assert!(why(with(json!({ "prompt": "prompts/digest.md" }))).contains("both"));
    assert!(why(with(json!({ "project": "web" }))).contains("`project`"));
    assert!(why(with(json!({ "only_if": "command", "gate_command": "true" }))).contains("command"));
    let twice = json!({ "id": "triage", "request": "Triage", "time": "09:00" });
    assert!(why(manifest(json!([twice, twice]))).contains("duplicate"));

    write(&tmp, &with(json!({ "only_if": "new_commits", "worktree": "new", "quiet_when_clear": true })));
    let loaded = PluginManifest::load(&tmp).unwrap();
    assert!(loaded.shipped_schedules[0].policy.quiet_when_clear && loaded.has_schedules());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_plugin_that_cannot_be_read_once_keeps_its_schedules() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-schedules-unread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let source = tmp.join("source");
    write(&source, &manifest(json!([])));
    let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.add_from_dir(&source).await.unwrap();
    let hourly: triggers::ScheduleSpec = serde_json::from_value(json!({ "id": "poll", "every_secs": 3600 })).unwrap();
    mgr.triggers.set("planner", &hourly, 1).unwrap();
    mgr.triggers.set("nobody", &hourly, 1).unwrap();
    mgr.shutdown().await;
    drop((mgr, shared));

    std::fs::write(tmp.join("home/plugins/planner").join(MANIFEST_FILE), "{").unwrap();
    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    assert!(mgr.get_slot("planner").is_err());
    mgr.tick_due_schedules_once().await;
    let kept = mgr.triggers.of("planner").unwrap();
    assert!(kept.iter().any(|one| one.next_run_ms > 1), "{kept:?}");
    assert!(mgr.triggers.of("nobody").unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}
