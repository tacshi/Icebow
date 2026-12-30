use icebow_proto::{KeeperState, Schedule, ScheduleKeeper, SessionId, SessionSchedule, When};

use super::*;

#[test]
fn v10_migration_backfills_schedule_meta_and_survives_run_deletion() {
    let folder = std::env::temp_dir().join(format!("icebow-store-v10-schedule-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let db_path = folder.join("state.sqlite");

    let live_when = When::Clock { days: Vec::new(), hour: None, minute: 0, every_hours: Some(3), between: None };
    let live_schedule = Schedule {
        id: "sched-live".into(),
        title: "Fix main's checks".into(),
        text: "Check CI on main.".into(),
        when: live_when.clone(),
        plugin: Some(ScheduleKeeper {
            plugin: "linear".into(),
            key: "triage".into(),
            name: "Linear".into(),
            shipped: true,
            new: false,
            state: KeeperState::On,
        }),
        ..Schedule::default()
    };
    let live_json = serde_json::to_string(&live_schedule).unwrap();

    // Build a pre-v10 database (schema_version = 9, no `schedule_meta` column on `sessions`).
    {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
             INSERT INTO meta (key, value) VALUES ('schema_version', 9);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE sessions (
                 id INTEGER PRIMARY KEY,
                 public_id TEXT,
                 title TEXT NOT NULL,
                 state TEXT NOT NULL,
                 says TEXT NOT NULL,
                 updated_ms INTEGER NOT NULL,
                 items INTEGER NOT NULL DEFAULT 0,
                 agent_session TEXT,
                 settled INTEGER NOT NULL DEFAULT 0,
                 next TEXT,
                 request TEXT,
                 turns INTEGER NOT NULL DEFAULT 0,
                 changes TEXT,
                 handed TEXT,
                 attached TEXT,
                 chosen TEXT,
                 held TEXT,
                 agent TEXT,
                 since_ms INTEGER NOT NULL DEFAULT 0,
                 archived INTEGER NOT NULL DEFAULT 0,
                 agent_choice TEXT,
                 hops INTEGER NOT NULL DEFAULT 0,
                 created_ms INTEGER NOT NULL DEFAULT 0,
                 tasks TEXT,
                 ci TEXT,
                 ci_folder TEXT,
                 ci_told INTEGER NOT NULL DEFAULT 0,
                 asked TEXT,
                 forks INTEGER NOT NULL DEFAULT 0,
                 pr_watch TEXT,
                 allowed TEXT,
                 paused TEXT,
                 agents TEXT,
                 asked_by TEXT,
                 settled_turns INTEGER,
                 role_meta TEXT,
                 role_hooks_muted INTEGER,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 context_usage TEXT,
                 draft TEXT,
                 recovery TEXT,
                 stall_warning TEXT,
                 prepare_failure TEXT,
                 git_work TEXT,
                 title_settled INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE schedule_runs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 schedule_id TEXT NOT NULL,
                 session_id TEXT,
                 begun_ms INTEGER NOT NULL,
                 ended_ms INTEGER,
                 outcome TEXT NOT NULL,
                 detail TEXT NOT NULL DEFAULT '',
                 summary TEXT NOT NULL DEFAULT '',
                 commit_sha TEXT NOT NULL DEFAULT '',
                 quiet_reported INTEGER,
                 taken_over INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO sessions (id, public_id, title, state, says, updated_ms)
             VALUES
                 (1, 'w-4k9m2a', 'Fix main checks', 'done', 'All good.', 1000),
                 (2, 'w-4k9m2b', 'Old nightly job', 'done', 'Done.', 2000),
                 (3, 'w-4k9m2c', 'Regular chat', 'done', 'Hi.', 3000);
             INSERT INTO schedule_runs (schedule_id, session_id, begun_ms, ended_ms, outcome)
             VALUES
                 ('sched-live', 'w-4k9m2a', 1000, 1500, 'attention'),
                 ('sched-gone', 'w-4k9m2b', 2000, 2500, 'quiet');",
        )
        .unwrap();
        db.execute("INSERT INTO settings (key, value) VALUES (?1, ?2)", ["schedule/sched-live", &live_json]).unwrap();
    }

    let store = Store::open(&db_path).unwrap();
    let version: i64 = store
        .read(|db| Ok(db.query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(version, schema::CURRENT_SCHEMA_VERSION);

    let live_summary = store.summary(&SessionId("w-4k9m2a".into())).unwrap().unwrap();
    assert_eq!(
        live_summary.schedule,
        Some(SessionSchedule {
            id: "sched-live".into(),
            title: "Fix main's checks".into(),
            when: Some(live_when),
            plugin: Some("linear".into()),
        })
    );

    let gone_summary = store.summary(&SessionId("w-4k9m2b".into())).unwrap().unwrap();
    assert_eq!(
        gone_summary.schedule,
        Some(SessionSchedule { id: "sched-gone".into(), title: String::new(), when: None, plugin: None })
    );

    let plain_summary = store.summary(&SessionId("w-4k9m2c".into())).unwrap().unwrap();
    assert_eq!(plain_summary.schedule, None);

    // Deleting all `schedule_runs` (schedule deletion or 100-run pruning) must NOT strip the badge.
    store.delete_schedule_runs("sched-live").unwrap();
    store.delete_schedule_runs("sched-gone").unwrap();
    assert_eq!(store.summary(&SessionId("w-4k9m2a".into())).unwrap().unwrap().schedule, live_summary.schedule);
    assert_eq!(store.summary(&SessionId("w-4k9m2b".into())).unwrap().unwrap().schedule, gone_summary.schedule);

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
