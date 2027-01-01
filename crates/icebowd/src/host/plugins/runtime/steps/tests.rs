use std::{
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

use icebow_proto::{Event, Item, Seq, SessionId, SessionState, SessionSummary, StepDetail, StepStatus};
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use super::{PluginSteps, StepNotifier, StepReader, Steps, held};
use crate::host::{
    plugins::{
        PluginManager, allow_unsandboxed_plugins_on_unsupported_os,
        manifest::MANIFEST_FILE,
        tests::{FakeBridge, open_manager},
    },
    shared::{Change, Shared},
};

/// Follows and unfollows sessions on demand and keeps every `plugin.steps` notification it hears.
const WATCHER_PLUGIN: &str = r#"import { hostCall, serve } from './sdk.mjs';

const heard = [];

serve({
  steps(params) {
    heard.push({ at: Date.now(), session: params.session, turn: params.turn });
  },
  async call({ method, params }) {
    if (method === 'follow') return hostCall('sessions.follow', params);
    if (method === 'unfollow') return hostCall('sessions.unfollow', params);
    if (method === 'heard') return { heard };
    if (method === 'crash') {
      setTimeout(() => process.exit(0), 20);
      return { bye: true };
    }
    if (method === 'stall') {
      setTimeout(() => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0), 20);
      return { stalled: true };
    }
    throw new Error(`Unknown method ${method}`);
  },
});
"#;

fn stage_watcher(dir: &Path, id: &str, inject: Value) {
    std::fs::create_dir_all(dir).unwrap();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/sdk.mjs");
    std::fs::copy(sdk, dir.join("sdk.mjs")).unwrap();
    std::fs::write(dir.join("plugin.mjs"), WATCHER_PLUGIN).unwrap();
    let manifest = json!({
        "id": id,
        "name": format!("Watcher {id}"),
        "tier": "subprocess",
        "inject": inject,
        "runtime": { "command": ["node", "plugin.mjs"] },
    });
    std::fs::write(dir.join(MANIFEST_FILE), manifest.to_string()).unwrap();
}

fn turn_json(number: u64, state: &str, steps: &[&str], origin: Option<&str>) -> Value {
    json!({
        "number": number,
        "state": state,
        "since_ms": 1_700_000_000_000_u64,
        "busy": null,
        "total": steps.len(),
        "steps": steps.iter().map(|text| json!({ "text": text, "status": "done" })).collect::<Vec<_>>(),
        "origin_plugin": origin,
        "origin_meta": null,
    })
}

fn summary_change(session: &SessionId, state: SessionState, turns: u64) -> Change {
    let summary: SessionSummary = serde_json::from_value(json!({
        "id": session.0,
        "title": "",
        "state": state,
        "says": "",
        "turns": turns,
    }))
    .unwrap();
    Change::Shell(Event::Session { seq: Seq(1), session: Box::new(summary) })
}

fn item_change(session: &SessionId, text: &str) -> Change {
    Change::Item {
        session: session.clone(),
        timed: crate::store::Timed {
            seq: Seq(1),
            at: 1,
            item: Item::Step {
                text: text.to_owned(),
                moment: false,
                detail: Some(StepDetail { status: StepStatus::Done, ..StepDetail::default() }),
            },
        },
    }
}

async fn heard_steps(mgr: &PluginManager, plugin: &str) -> Vec<Value> {
    let ans = mgr.call_plugin(plugin, None, None, "heard", json!({})).await.unwrap();
    ans["heard"].as_array().cloned().unwrap_or_default()
}

async fn wait_for_heard(mgr: &PluginManager, plugin: &str, count: usize) -> Vec<Value> {
    for _ in 0..80 {
        let items = heard_steps(mgr, plugin).await;
        if items.len() >= count {
            return items;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let items = heard_steps(mgr, plugin).await;
    panic!("expected at least {count} notifications, got {}: {items:?}", items.len());
}

#[tokio::test]
async fn slow_consumer_holds_backpressure_and_skips_to_latest() {
    let tmp = std::env::temp_dir().join(format!("icebow-steps-backpressure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let shared = Shared::open(&tmp).unwrap();
    let all = Arc::new(Steps::with_pace(shared, Duration::from_millis(30)));
    let plugin_steps = PluginSteps::new("slow", all.clone());

    let current = Arc::new(Mutex::new(json!({ "number": 1, "state": "running", "total": 1 })));
    let read_cur = current.clone();
    let read: StepReader = Arc::new(move |_, _| Ok(Some(held(&read_cur).clone())));

    let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
    let hold_next = Arc::new(Mutex::new(Option::<oneshot::Sender<()>>::None));
    let sent_cb = sent.clone();
    let hold_cb = hold_next.clone();
    let notify: StepNotifier = Arc::new(move |_, turn| {
        let (tx, rx) = oneshot::channel();
        sent_cb.lock().unwrap().push(turn.clone().unwrap_or(Value::Null));
        let mut held_tx = hold_cb.lock().unwrap();
        if held_tx.is_none() {
            // Hold the first notification unacknowledged to simulate a full stdin pipe.
            *held_tx = Some(tx);
            return Some(rx);
        }
        let _ = tx.send(());
        Some(rx)
    });

    let (_stop_tx, stopped) = watch::channel(false);
    let follows = plugin_steps.attach(read, notify, stopped);
    let sid = SessionId("w1".into());
    follows.answer("sessions.follow", &json!({ "session": "w1" }), |_| {}).await;

    // First change queues one notification and blocks waiting for the pipe to drain.
    *held(&current) = json!({ "number": 1, "state": "running", "total": 2 });
    all.changed(&sid);
    for _ in 0..50 {
        if sent.lock().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(sent.lock().unwrap().len(), 1);

    // Emit 300 more changes while the pipe is blocked; nothing more may be queued.
    for n in 3..=302 {
        *held(&current) = json!({ "number": 1, "state": "running", "total": n });
        all.changed(&sid);
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(sent.lock().unwrap().len(), 1, "blocked stdin pipe must hold at most one pending notification");

    // Once the pipe drains, only the latest state (302) is delivered, skipping 3..=301.
    hold_next.lock().unwrap().take().unwrap().send(()).unwrap();
    for _ in 0..50 {
        if sent.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let notifications = sent.lock().unwrap().clone();
    assert_eq!(notifications.len(), 2, "{notifications:?}");
    assert_eq!(notifications[1]["total"], 302);

    plugin_steps.close();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn live_steps_skips_steps_in_between_and_tells_the_end_once() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-plug-steps-pace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("watcher");
    stage_watcher(&src, "watcher", json!(["sessions.read"]));

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, shared) = open_manager(&tmp, bridge.clone());
    mgr.add_from_dir(&src).await.unwrap();

    let session = SessionId("w1".into());
    let set_turn = |now: Value| {
        bridge.session_turns.lock().unwrap().entry(session.clone()).or_default().push(now);
    };
    set_turn(turn_json(1, "running", &["step 1"], None));

    // `sessions.follow` returns the same shape as `sessions.steps`.
    let initial = mgr.call_plugin("watcher", None, None, "follow", json!({ "session": "w1" })).await.unwrap();
    assert_eq!(initial["turn"], turn_json(1, "running", &["step 1"], None));

    // First change after following arrives promptly.
    set_turn(turn_json(1, "running", &["step 1", "step 2"], None));
    shared.tell(item_change(&session, "step 2"));
    let first = wait_for_heard(&mgr, "watcher", 1).await;
    assert_eq!(first[0]["session"], "w1");
    assert_eq!(first[0]["turn"]["total"], 2);

    // Rapid intermediate steps within 1s are skipped; only the latest is delivered after ~1s.
    for (at, steps) in [
        ("step 3", &["step 1", "step 2", "step 3"][..]),
        ("step 4", &["step 1", "step 2", "step 3", "step 4"][..]),
        ("step 5", &["step 1", "step 2", "step 3", "step 4", "step 5"][..]),
    ] {
        set_turn(turn_json(1, "running", steps, None));
        shared.tell(item_change(&session, at));
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(heard_steps(&mgr, "watcher").await.len(), 1, "intermediate steps must wait for the 1s pace");

    let paced = wait_for_heard(&mgr, "watcher", 2).await;
    assert_eq!(paced.len(), 2, "steps 3 and 4 must be skipped, not queued: {paced:?}");
    assert_eq!(paced[1]["turn"]["total"], 5);
    let gap_ms = paced[1]["at"].as_u64().unwrap().saturating_sub(paced[0]["at"].as_u64().unwrap());
    assert!(gap_ms >= 850, "notifications for one running session must be paced ~1s apart (gap={gap_ms}ms)");

    // Turn ends within the cooldown after step 5: intermediate running step 6 is skipped and the
    // end is told immediately with the turn's last state.
    set_turn(turn_json(1, "running", &["step 1", "step 2", "step 3", "step 4", "step 5", "step 6"], None));
    shared.tell(item_change(&session, "step 6"));
    set_turn(turn_json(1, "done", &["step 1", "step 2", "step 3", "step 4", "step 5", "step 6"], None));
    shared.tell(summary_change(&session, SessionState::Done, 1));
    let ended = wait_for_heard(&mgr, "watcher", 3).await;
    assert_eq!(ended.len(), 3);
    assert_eq!(ended[2]["turn"]["state"], "done");
    assert_eq!(ended[2]["turn"]["total"], 6);

    // Repeated terminal / unchanged events must NOT tell the end a second time.
    shared.tell(summary_change(&session, SessionState::Done, 1));
    mgr.steps_changed(&session);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(heard_steps(&mgr, "watcher").await.len(), 3, "the end must be told only once");

    // `set_session_turn_origin` nudges followers even when no `Change` is emitted on `Shared`.
    set_turn(turn_json(2, "running", &["step 1"], Some("discord")));
    mgr.set_session_turn_origin(&session, Some(2), Some("discord"), None);
    let with_origin = wait_for_heard(&mgr, "watcher", 4).await;
    assert_eq!(with_origin[3]["turn"]["number"], 2);
    assert_eq!(with_origin[3]["turn"]["origin_plugin"], "discord");

    // Session deletion (`Event::Gone`) notifies `turn: null` once.
    bridge.session_turns.lock().unwrap().remove(&session);
    shared.tell(Change::Shell(Event::Gone { seq: Seq(2), id: session.clone() }));
    let gone = wait_for_heard(&mgr, "watcher", 5).await;
    assert!(gone[4]["turn"].is_null(), "deleted session must report null turn: {:?}", gone[4]);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn live_steps_stops_on_unfollow_process_exit_and_disable() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-plug-steps-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("watcher");
    stage_watcher(&src, "watcher", json!(["sessions.read"]));

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, shared) = open_manager(&tmp, bridge.clone());
    mgr.add_from_dir(&src).await.unwrap();

    let session = SessionId("w1".into());
    let set_turn = |now: Value| {
        bridge.session_turns.lock().unwrap().entry(session.clone()).or_default().push(now);
    };
    set_turn(turn_json(1, "running", &["s1"], None));

    // 1. Unfollow stops notifications immediately.
    mgr.call_plugin("watcher", None, None, "follow", json!({ "session": "w1" })).await.unwrap();
    set_turn(turn_json(1, "running", &["s1", "s2"], None));
    shared.tell(item_change(&session, "s2"));
    wait_for_heard(&mgr, "watcher", 1).await;

    mgr.call_plugin("watcher", None, None, "unfollow", json!({ "session": "w1" })).await.unwrap();
    let asked_after_unfollow = bridge.steps_asked.load(Ordering::SeqCst);
    set_turn(turn_json(1, "done", &["s1", "s2", "s3"], None));
    shared.tell(summary_change(&session, SessionState::Done, 1));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(bridge.steps_asked.load(Ordering::SeqCst), asked_after_unfollow, "unfollow must stop checking session");
    assert_eq!(heard_steps(&mgr, "watcher").await.len(), 1, "no notifications after unfollow");

    // 2. Process exit ends following (not persisted across restarts).
    set_turn(turn_json(2, "running", &["s1"], None));
    mgr.call_plugin("watcher", None, None, "follow", json!({ "session": "w1" })).await.unwrap();
    mgr.call_plugin("watcher", None, None, "crash", json!({})).await.unwrap();
    for _ in 0..80 {
        if !mgr.summary_of("watcher").unwrap().running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!mgr.summary_of("watcher").unwrap().running, "process should have exited");
    let asked_after_exit = bridge.steps_asked.load(Ordering::SeqCst);
    set_turn(turn_json(2, "done", &["s1", "s2"], None));
    shared.tell(summary_change(&session, SessionState::Done, 2));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(bridge.steps_asked.load(Ordering::SeqCst), asked_after_exit, "exited process must stop following");
    // Respawning the plugin starts fresh with nothing followed until it calls `sessions.follow` again.
    assert!(heard_steps(&mgr, "watcher").await.is_empty());

    // 3. Disabling the plugin stops following immediately.
    set_turn(turn_json(3, "running", &["s1"], None));
    mgr.call_plugin("watcher", None, None, "follow", json!({ "session": "w1" })).await.unwrap();
    mgr.set_enabled("watcher", false).await.unwrap();
    let asked_after_disable = bridge.steps_asked.load(Ordering::SeqCst);
    set_turn(turn_json(3, "done", &["s1", "s2"], None));
    shared.tell(summary_change(&session, SessionState::Done, 3));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(bridge.steps_asked.load(Ordering::SeqCst), asked_after_disable, "disabled plugin must stop following");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn live_steps_enforces_32_session_limit_and_requires_sessions_read() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-plug-steps-limit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let reader_src = tmp.join("reader");
    let blind_src = tmp.join("blind");
    stage_watcher(&reader_src, "reader", json!(["sessions.read"]));
    stage_watcher(&blind_src, "blind", json!([]));

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, _) = open_manager(&tmp, bridge);
    mgr.add_from_dir(&reader_src).await.unwrap();
    mgr.add_from_dir(&blind_src).await.unwrap();

    // Without `sessions.read`, both follow and unfollow are refused.
    for method in ["follow", "unfollow"] {
        let err = mgr.call_plugin("blind", None, None, method, json!({ "session": "w1" })).await.unwrap_err();
        assert!(err.to_string().contains("sessions.read"), "{method} without sessions.read: {err}");
    }

    // With `sessions.read`, up to 32 distinct sessions may be followed at once.
    for i in 1..=32 {
        mgr.call_plugin("reader", None, None, "follow", json!({ "session": format!("w{i}") })).await.unwrap();
    }
    // Re-following an already-followed session does not consume a new slot.
    mgr.call_plugin("reader", None, None, "follow", json!({ "session": "w1" })).await.unwrap();
    let over = mgr.call_plugin("reader", None, None, "follow", json!({ "session": "w33" })).await.unwrap_err();
    assert!(over.to_string().contains("32"), "expected 32-session limit error: {over}");

    // Unfollowing one frees a slot for another session.
    mgr.call_plugin("reader", None, None, "unfollow", json!({ "session": "w1" })).await.unwrap();
    mgr.call_plugin("reader", None, None, "follow", json!({ "session": "w33" })).await.unwrap();

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn live_steps_stays_bounded_when_plugin_stops_reading() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-plug-steps-stuck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("stuck");
    stage_watcher(&src, "stuck", json!(["sessions.read"]));

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, shared) = open_manager(&tmp, bridge.clone());
    mgr.add_from_dir(&src).await.unwrap();

    let session = SessionId("w1".into());
    let large_step = "x".repeat(1024);
    bridge.session_turns.lock().unwrap().insert(session.clone(), vec![turn_json(1, "running", &[&large_step], None)]);
    mgr.call_plugin("stuck", None, None, "follow", json!({ "session": "w1" })).await.unwrap();
    mgr.call_plugin("stuck", None, None, "stall", json!({})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Emit a large burst of changes while the plugin is wedged and not reading stdin.
    let before = bridge.steps_asked.load(Ordering::SeqCst);
    for i in 2..=500 {
        let label = format!("{large_step}-{i}");
        bridge.session_turns.lock().unwrap().insert(session.clone(), vec![turn_json(1, "running", &[&label], None)]);
        shared.tell(item_change(&session, &label));
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let reads = bridge.steps_asked.load(Ordering::SeqCst) - before;
    assert!(reads <= 5, "stuck plugin must coalesce bursts instead of queuing every step (reads={reads})");

    // Disabling must terminate the stuck plugin and sender task cleanly without hanging.
    tokio::time::timeout(Duration::from_secs(5), mgr.set_enabled("stuck", false))
        .await
        .expect("disable must not hang on a wedged follower")
        .unwrap();

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn live_steps_tracks_real_store_steps_and_turn_origin() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-plug-steps-real-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let src = tmp.join("watcher");
    stage_watcher(&src, "watcher", json!(["sessions.read"]));

    let shared = Shared::open(&home).unwrap();
    let mgr = crate::host::open_plugins(&home, &shared).unwrap();
    mgr.add_from_dir(&src).await.unwrap();

    let taken = crate::store::Taken { agent: "claude", choice: "", hops: 0 };
    let Event::Session { session: started, .. } = shared.store().start("Tidy", "Working", &[], taken, None).unwrap()
    else {
        panic!("expected session event");
    };
    let sid = started.id;

    let initial = mgr.call_plugin("watcher", None, None, "follow", json!({ "session": sid.0 })).await.unwrap();
    assert_eq!(initial["turn"]["number"], 1);
    assert_eq!(initial["turn"]["state"], "running");
    assert_eq!(initial["turn"]["total"], 0);
    assert!(initial["turn"]["origin_plugin"].is_null());

    // Setting turn origin notifies followers even before any step item is written.
    mgr.set_session_turn_origin(&sid, Some(1), Some("discord"), Some(&json!({ "channelId": "777" })));
    let with_origin = wait_for_heard(&mgr, "watcher", 1).await;
    assert_eq!(with_origin[0]["turn"]["origin_plugin"], "discord");
    assert_eq!(with_origin[0]["turn"]["origin_meta"]["channelId"], "777");

    // Appending a step and finishing the turn delivers the final state with total == 1.
    let step = Item::Step {
        text: "Run cargo test".into(),
        moment: false,
        detail: Some(StepDetail { id: "c1".into(), status: StepStatus::Done, ..StepDetail::default() }),
    };
    let (timed, _) = shared.store().append_any(&sid, &step).unwrap().unwrap();
    shared.tell(Change::Item { session: sid.clone(), timed });
    let end_event = shared.store().settle(&sid, SessionState::Done, "All good.").unwrap().unwrap();
    shared.tell(Change::Shell(end_event));

    let ended = wait_for_heard(&mgr, "watcher", 2).await;
    assert_eq!(ended[1]["turn"]["state"], "done");
    assert_eq!(ended[1]["turn"]["total"], 1);
    assert_eq!(ended[1]["turn"]["steps"][0]["text"], "Run cargo test");

    // Its end may be told of once the next began, which is someone else's.
    mgr.set_session_turn_origin(&sid, Some(2), None, None);
    assert_eq!(mgr.turn_origin(&sid, 1).expect("the turn that ended keeps its origin").0, "discord");
    assert_eq!(mgr.turn_origin(&sid, 2), None);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// What a follower is sent while `play` changes the turns a session reports.
async fn sent_while(
    name: &str,
    play: impl AsyncFnOnce(&Mutex<Result<Vec<Value>, String>>, &Steps, &super::ProcessFollows, &SessionId),
) -> Vec<Value> {
    let tmp = std::env::temp_dir().join(format!("icebow-steps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let all = Arc::new(Steps::with_pace(Shared::open(&tmp).unwrap(), Duration::from_millis(30)));
    let plugin_steps = PluginSteps::new(name, all.clone());
    let turns: Arc<Mutex<Result<Vec<Value>, String>>> =
        Arc::new(Mutex::new(Ok(vec![json!({ "number": 1, "state": "running", "total": 1 })])));
    let now = turns.clone();
    let read: StepReader = Arc::new(move |_, want| match held(&now).as_ref() {
        Ok(list) => Ok(list.iter().rev().find(|t| want.is_none_or(|n| t["number"] == n)).cloned()),
        Err(why) => Err(anyhow::Error::msg(why.clone())),
    });
    let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
    let keep = sent.clone();
    let notify: StepNotifier = Arc::new(move |_, turn| {
        let (tx, rx) = oneshot::channel();
        held(&keep).push(turn.clone().unwrap_or(Value::Null));
        let _ = tx.send(());
        Some(rx)
    });
    let (_stop, stopped) = watch::channel(false);
    let follows = plugin_steps.attach(read, notify, stopped);
    let session = SessionId("w1".into());
    follows.answer("sessions.follow", &json!({ "session": "w1" }), |_| {}).await;
    play(&turns, &all, &follows, &session).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    plugin_steps.close();
    let _ = std::fs::remove_dir_all(&tmp);
    held(&sent).clone()
}

#[tokio::test]
async fn the_end_is_told_though_the_next_turn_began() {
    let told = sent_while("next-turn", async |turns, all, _, session| {
        *held(turns) = Ok(vec![
            json!({ "number": 1, "state": "done", "total": 5 }),
            json!({ "number": 2, "state": "running", "total": 0 }),
        ]);
        all.changed(session);
    })
    .await;
    let ends: Vec<usize> =
        told.iter().enumerate().filter_map(|(i, t)| (t["number"] == 1 && t["state"] == "done").then_some(i)).collect();
    let next = told.iter().position(|t| t["number"] == 2 && t["state"] == "running");
    assert_eq!(ends.len(), 1, "turn 1's end must be told once: {told:?}");
    assert_eq!(told[ends[0]]["total"], 5, "turn 1's end must carry its last state: {told:?}");
    let next = next.unwrap_or_else(|| panic!("turn 2 must follow turn 1's end: {told:?}"));
    assert!(ends[0] < next, "turn 1's end must come before turn 2: {told:?}");
}

#[tokio::test]
async fn the_end_is_told_though_a_read_failed() {
    let told = sent_while("failed-read", async |turns, all, _, session| {
        *held(turns) = Err("the database is busy".into());
        all.changed(session);
        tokio::time::sleep(Duration::from_millis(100)).await;
        *held(turns) = Ok(vec![json!({ "number": 1, "state": "done", "total": 5 })]);
    })
    .await;
    let ends: Vec<&Value> = told.iter().filter(|t| t["state"] == "done").collect();
    assert_eq!(ends.len(), 1, "turn 1's end must be told once after read recovers: {told:?}");
    assert_eq!(ends[0]["total"], 5, "{told:?}");
}

#[tokio::test]
async fn failed_refollow_keeps_pending_end() {
    let told = sent_while("failed-refollow", async |turns, all, follows, session| {
        *held(turns) = Err("the database is busy".into());
        all.changed(session);
        let mut refollow_err = false;
        follows.answer("sessions.follow", &json!({ "session": "w1" }), |res| refollow_err = res.is_err()).await;
        assert!(refollow_err, "re-follow must surface the read error");
        *held(turns) = Ok(vec![json!({ "number": 1, "state": "done", "total": 5 })]);
    })
    .await;
    let ends: Vec<&Value> = told.iter().filter(|t| t["state"] == "done").collect();
    assert_eq!(ends.len(), 1, "pending end must survive a failed re-follow: {told:?}");
    assert_eq!(ends[0]["total"], 5, "{told:?}");
}
