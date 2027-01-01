use icebow_proto::{RunOutcome, SessionSchedule, When};

use super::*;

#[test]
fn a_session_says_which_schedule_began_it_once_the_runs_of_that_are_deleted() {
    let (folder, mut store) = fresh("schedule-badge");
    let schedule = SessionSchedule {
        id: "sched-live".into(),
        title: "Fix main's checks".into(),
        when: Some(When::Clock { days: Vec::new(), hour: None, minute: 0, every_hours: Some(3), between: None }),
        plugin: Some("linear".into()),
    };
    let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
    let begun_by = store
        .start_with_shared_and_schedule("Check CI", "Starting", &[], taken, None, None, &[], Some(&schedule))
        .unwrap();
    let Event::Session { session, .. } = begun_by else { panic!("a session that starts says so") };
    store
        .record_schedule_run(&NewScheduleRun {
            schedule_id: &schedule.id,
            session_id: Some(&session.id),
            begun_ms: 1_000,
            ended_ms: Some(1_500),
            outcome: RunOutcome::Attention,
            detail: "",
            summary: "",
            commit_sha: "",
        })
        .unwrap();
    let plain = begun(&mut store, "Regular chat").id;

    store.delete_schedule_runs(&schedule.id).unwrap();
    let of = |session: &SessionId| store.summary(session).unwrap().unwrap().schedule;
    assert_eq!((of(&session.id), of(&plain)), (Some(schedule), None));

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
