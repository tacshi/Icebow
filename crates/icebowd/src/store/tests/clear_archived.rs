use std::collections::HashSet;

use super::*;

fn fresh(name: &str) -> (PathBuf, Store) {
    let folder = std::env::temp_dir().join(format!("icebow-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let store = Store::open(&folder.join("state.sqlite")).unwrap();
    (folder, store)
}

fn begun(store: &mut Store, title: &str) -> SessionSummary {
    let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
    let Event::Session { session, .. } = store.start(title, "Starting", &[], taken, None).unwrap() else {
        panic!("a session that starts says so")
    };
    *session
}

#[test]
fn clear_archived_deletes_archived_sessions_and_keeps_active_ones() {
    let (folder, mut store) = fresh("clear-archived");
    let kept = begun(&mut store, "Active work").id;
    let gone = begun(&mut store, "Old archived work").id;
    let unconfirmed = begun(&mut store, "Archived later").id;
    store.append_any(&kept, &Item::Message { text: "Still here.".into(), turn: 1 }).unwrap();
    store.append_any(&gone, &Item::Message { text: "Put away.".into(), turn: 1 }).unwrap();
    store.settle(&gone, SessionState::Done, "Done.").unwrap();
    store.archive(&gone, true).unwrap();
    store.settle(&unconfirmed, SessionState::Done, "Done.").unwrap();
    store.archive(&unconfirmed, true).unwrap();

    // Passing `only` restricts deletion to the confirmed IDs and emits Event::Gone per deletion.
    let only = HashSet::from([gone.clone()]);
    let skip = HashSet::new();
    let res = store.clear_archived(Some(&only), &skip).unwrap();
    assert_eq!((res.cleared_archived, res.kept, res.cleared.len()), (1, 0, 1));
    assert_eq!(res.cleared[0].id, gone);
    assert!(matches!(res.events.as_slice(), [Event::Gone { id, .. }] if *id == gone));
    assert!(store.summary(&gone).unwrap().is_none());
    assert!(store.summary(&kept).unwrap().is_some());
    assert!(store.summary(&unconfirmed).unwrap().is_some());

    // Passing `None` clears the remaining archived session, then repeating is a no-op.
    let res = store.clear_archived(None, &skip).unwrap();
    assert_eq!((res.cleared_archived, res.kept), (1, 0));
    assert!(store.summary(&unconfirmed).unwrap().is_none());
    let again = store.clear_archived(None, &skip).unwrap();
    assert_eq!((again.cleared_archived, again.kept, again.events.len()), (0, 0, 0));

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn clear_archived_protects_worktrees_and_fork_pictures_and_removes_local_sidecars() {
    let (folder, mut store) = fresh("clear-archived-safety");
    let skip = HashSet::new();

    // 1. Archived session with an uncleaned session-made worktree branch is kept.
    let wt_session = begun(&mut store, "Unmerged worktree").id;
    store.settle(&wt_session, SessionState::Done, "Done.").unwrap();
    let wt_row = store.row(&wt_session).unwrap();
    store
        .db
        .execute(
            "INSERT INTO session_projects (session_id, position, name, path, origin, branch, made)
             VALUES (?1, 0, 'repo', '/tmp/wt', '/tmp/repo', ?2, 1)",
            params![wt_row, &wt_session.0],
        )
        .unwrap();
    store.archive(&wt_session, true).unwrap();

    // 2. Archived parent with a picture inherited by a surviving non-archived fork is kept.
    let pic_parent = begun(&mut store, "Parent with screenshot").id;
    store.settle(&pic_parent, SessionState::Done, "Done.").unwrap();
    let pic_fork = begun(&mut store, "Active fork").id;
    let parent_row = store.row(&pic_parent).unwrap();
    let fork_row = store.row(&pic_fork).unwrap();
    store
        .db
        .execute(
            "INSERT INTO inherited_pictures (session_id, owner, name) VALUES (?1, ?2, 'shot.png')",
            params![fork_row, parent_row],
        )
        .unwrap();
    store.archive(&pic_parent, true).unwrap();

    // 3. Archived parent with a resting bound local sidecar deletes both together.
    let sidecar_parent = begun(&mut store, "Parent with sidecar").id;
    let sidecar_child = begun(&mut store, "Bound sidecar").id;
    store.settle(&sidecar_parent, SessionState::Done, "Done.").unwrap();
    store.settle(&sidecar_child, SessionState::Done, "Done.").unwrap();
    let sp_row = store.row(&sidecar_parent).unwrap();
    let sc_row = store.row(&sidecar_child).unwrap();
    store
        .db
        .execute(
            "INSERT INTO session_roles (parent_session_id, role, child_session_id, remote_host)
             VALUES (?1, 'claude', ?2, '')",
            params![sp_row, sc_row],
        )
        .unwrap();
    store.archive(&sidecar_parent, true).unwrap();

    // 4. Archived parent whose bound local sidecar is still running is kept.
    let busy_parent = begun(&mut store, "Parent with busy sidecar").id;
    let busy_sidecar = begun(&mut store, "Busy sidecar").id;
    store.settle(&busy_parent, SessionState::Done, "Done.").unwrap();
    let bp_row = store.row(&busy_parent).unwrap();
    let bs_row = store.row(&busy_sidecar).unwrap();
    store
        .db
        .execute(
            "INSERT INTO session_roles (parent_session_id, role, child_session_id, remote_host)
             VALUES (?1, 'codex', ?2, '')",
            params![bp_row, bs_row],
        )
        .unwrap();
    store.archive(&busy_parent, true).unwrap();

    let res = store.clear_archived(None, &skip).unwrap();
    assert_eq!(res.cleared_archived, 1, "only sidecar_parent should clear");
    assert_eq!(res.kept, 3, "wt_session, pic_parent, and busy_parent should be kept");
    let gone_ids: Vec<SessionId> = res
        .events
        .iter()
        .map(|ev| match ev {
            Event::Gone { id, .. } => id.clone(),
            other => panic!("expected Event::Gone, got {other:?}"),
        })
        .collect();
    assert!(gone_ids.contains(&sidecar_parent));
    assert!(gone_ids.contains(&sidecar_child));
    assert!(store.summary(&sidecar_parent).unwrap().is_none());
    assert!(store.summary(&sidecar_child).unwrap().is_none());

    // Surviving fork can still resolve its inherited picture from `pic_parent`.
    assert_eq!(
        store.picture_owner(&pic_fork, &format!("shown-{}", pic_parent.0), "shot.png").unwrap(),
        Some(pic_parent.clone())
    );
    assert!(store.summary(&wt_session).unwrap().is_some());
    assert!(store.summary(&busy_parent).unwrap().is_some());
    assert!(store.summary(&busy_sidecar).unwrap().is_some());

    // Once the fork is archived too, clearing deletes both `pic_parent` and `pic_fork` cleanly.
    store.settle(&pic_fork, SessionState::Done, "Done.").unwrap();
    store.archive(&pic_fork, true).unwrap();
    let only_pair = HashSet::from([pic_parent.clone(), pic_fork.clone()]);
    let res2 = store.clear_archived(Some(&only_pair), &skip).unwrap();
    assert_eq!((res2.cleared_archived, res2.kept), (2, 0));
    assert!(store.summary(&pic_parent).unwrap().is_none());
    assert!(store.summary(&pic_fork).unwrap().is_none());

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
