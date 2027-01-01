//! What a window is told of all sessions when it opens.

use super::*;

#[test]
fn light_and_recent_snapshots_bound_session_payloads() {
    let (folder, mut store) = fresh("light-recent-snapshots");
    let taken = Taken { agent: "agy", choice: "auto", hops: 0 };
    let mut ids = Vec::new();
    for i in 0..5 {
        let Event::Session { session, .. } = store.start(&format!("Task {i}"), "Running", &[], taken, None).unwrap()
        else {
            panic!("expected session");
        };
        if i < 4 {
            store.settle(&session.id, SessionState::Done, "Done").unwrap();
        }
        ids.push(session.id);
    }

    // `light_snapshot(None)` sends zero sessions and zero projects.
    let Event::Snapshot { sessions, projects, .. } = store.light_snapshot(None).unwrap() else {
        panic!("expected snapshot");
    };
    assert!(sessions.is_empty());
    assert!(projects.is_empty());

    // `light_snapshot(Some(id))` sends only that single targeted session.
    let Event::Snapshot { sessions, projects, .. } = store.light_snapshot(Some(&ids[1])).unwrap() else {
        panic!("expected snapshot");
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, ids[1]);
    assert!(projects.is_empty());

    // `recent_snapshot` keeps active sessions plus top `limit` recent non-archived sessions.
    let Event::Snapshot { sessions, .. } = store.recent_snapshot(None, 2, false).unwrap() else {
        panic!("expected snapshot");
    };
    assert!(sessions.iter().any(|s| s.id == ids[4]), "running session must be included");
    assert!(sessions.len() <= 3, "expected at most active + limit sessions, got {}", sessions.len());

    let _ = std::fs::remove_dir_all(&folder);
}
