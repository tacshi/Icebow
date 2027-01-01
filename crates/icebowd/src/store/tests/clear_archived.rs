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

/// Keeps rows in every table that has a column for a session. For tables with more than one
/// session column, seeds one row per session column putting `(row, session)` in that column and
/// the surviving sibling `(other_row, other)` in the other session columns so each column's
/// cleanup is proved independently.
fn keep_something_everywhere(
    store: &Store,
    row: i64,
    session: &SessionId,
    other_row: i64,
    other: &SessionId,
) -> Vec<(String, String)> {
    let mut asked = store
        .db
        .prepare(
            "SELECT kept.name, part.name, part.type, part.\"notnull\" AND part.dflt_value IS NULL
             FROM sqlite_master AS kept, pragma_table_info(kept.name) AS part
             WHERE kept.type = 'table' AND kept.name NOT LIKE 'sqlite_%' AND kept.name != 'sessions'",
        )
        .unwrap();
    let mut tables: HashMap<String, Vec<(String, String, bool)>> = HashMap::new();
    let columns = asked.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))).unwrap();
    for (table, column) in columns.map(Result::unwrap) {
        let table: String = table;
        tables.entry(table).or_default().push(column);
    }
    let of_a_session = |column: &str| {
        matches!(column, "owner" | "scope" | "child_session")
            || (column.ends_with("session_id") && column != "remote_session_id")
    };
    let mut kept = Vec::new();
    for (table, columns) in tables {
        // Whose a task is or who spawned a teammate in another team's history stays on that team's board.
        let names = |column: &str| {
            of_a_session(column)
                && !matches!((table.as_str(), column), ("team_tasks", "owner") | ("team_members", "parent_session_id"))
        };
        let session_cols: Vec<&str> = columns.iter().filter(|(c, ..)| names(c)).map(|(c, ..)| c.as_str()).collect();
        if session_cols.is_empty() {
            continue;
        }
        for (idx, target_col) in session_cols.iter().enumerate() {
            let (mut put, mut values) = (Vec::new(), Vec::new());
            // `clear_archived` intentionally protects a session whose picture is inherited by a
            // surviving session (`inherited_pictures.owner`), so use `gone` in both columns for
            // the `owner` check; the sibling `session_id` row still uses `other` as owner.
            let same_session_for_protected_owner = table == "inherited_pictures" && *target_col == "owner";
            // For `session_roles`, a local (`remote_host = ''`) row whose parent is `gone` would
            // delete its resting child sidecar (`other`), so mark that row remote to test parent
            // cleanup while keeping `other` alive.
            let mark_remote_role = table == "session_roles" && *target_col == "parent_session_id";
            for (column, kind, needed) in &columns {
                let value = if names(column) {
                    let use_gone = column == target_col || same_session_for_protected_owner;
                    let (r, s) = if use_gone { (row, session) } else { (other_row, other) };
                    match kind.as_str() {
                        "INTEGER" => r.to_string(),
                        _ if column == "scope" => format!("'session:{}'", s.0),
                        _ => format!("'{}'", s.0),
                    }
                } else if mark_remote_role && column == "remote_host" {
                    "'peer-host'".into()
                } else if *needed {
                    match kind.as_str() {
                        "INTEGER" => (idx + 1).to_string(),
                        _ => format!("'x-{idx}'"),
                    }
                } else {
                    continue;
                };
                put.push(column.as_str());
                values.push(value);
            }
            kept.push((table.clone(), (*target_col).to_owned()));
            store
                .db
                .execute(
                    &format!("INSERT OR REPLACE INTO {table} ({}) VALUES ({})", put.join(", "), values.join(", ")),
                    [],
                )
                .unwrap_or_else(|why| panic!("{table}.{target_col}: {why}"));
        }
    }
    kept
}

#[test]
fn nothing_kept_of_a_cleared_session_is_left_for_a_later_one() {
    let (folder, mut store) = fresh("clear-archived-all");
    let other = begun(&mut store, "Surviving sibling").id;
    let gone = begun(&mut store, "Private plans").id;
    store.settle(&gone, SessionState::Done, "Done.").unwrap();
    store.archive(&gone, true).unwrap();
    let other_row = store.row(&other).unwrap();
    let row = store.row(&gone).unwrap();
    let kept = keep_something_everywhere(&store, row, &gone, other_row, &other);
    assert!(kept.iter().any(|(table, _)| table == "team_tasks"), "{kept:?}");
    assert!(kept.iter().any(|(table, _)| table == "team_allowed_agents"), "{kept:?}");
    assert!(kept.iter().any(|(table, _)| table == "team_task_reviewers"), "{kept:?}");
    assert!(kept.iter().any(|(table, col)| table == "team_members" && col == "member_session_id"), "{kept:?}");
    assert_eq!(store.clear_archived(None, &HashSet::new()).unwrap().cleared_archived, 1);

    // Surviving sibling session stays intact, and its `team_members` row for `gone` has
    // `member_session_id` nulled via `ON DELETE SET NULL` instead of holding a dangling row ID.
    assert!(store.summary(&other).unwrap().is_some());
    let nulled_member: Option<i64> = store
        .db
        .query_row("SELECT member_session_id FROM team_members WHERE root_session_id = ?1", [other_row], |r| r.get(0))
        .unwrap();
    assert_eq!(nulled_member, None, "team_members.member_session_id must be nulled by ON DELETE SET NULL");

    let mut left = Vec::new();
    for (table, column) in &kept {
        let asked = format!("SELECT count(*) FROM {table} WHERE {column} IN (?1, ?2, 'session:' || ?2)");
        let count: i64 = store.db.query_row(&asked, params![row, gone.0], |row| row.get(0)).unwrap();
        if count > 0 {
            left.push(format!("{table}.{column}"));
        }
    }
    left.sort();
    // What plugins are yet to hear of it, and the history of the schedule that began it.
    assert_eq!(left, ["plugin_outbox.session_id", "schedule_runs.session_id"]);
    let later = begun(&mut store, "Chart the tides").id;
    assert_ne!(store.row(&later).unwrap(), row);

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn clear_archived_clears_surviving_member_team_meta_and_recomputes_surviving_root_meta() {
    let (folder, mut store) = fresh("clear-archived-team-meta");
    let skip = HashSet::new();

    // Case 1: Team root is archived and cleared while local member survives -> member's
    // `sessions.team_meta` is cleared to NULL and an `Event::Session` update is emitted.
    let root_a = begun(&mut store, "Team A root").id;
    let member_a = begun(&mut store, "Team A member").id;
    store.team_mutate(TeamOp::RegisterLocal { root: &root_a, parent: &root_a, member: &member_a }).unwrap();
    assert!(store.summary(&member_a).unwrap().unwrap().team.is_some());
    store.settle(&root_a, SessionState::Done, "Done.").unwrap();
    store.archive(&root_a, true).unwrap();

    let only_root_a = HashSet::from([root_a.clone()]);
    let res_a = store.clear_archived(Some(&only_root_a), &skip).unwrap();
    assert_eq!(res_a.cleared_archived, 1);
    assert!(
        store.summary(&member_a).unwrap().unwrap().team.is_none(),
        "clearing a team root must clear stale team_meta on surviving local members"
    );
    assert!(
        res_a
            .events
            .iter()
            .any(|ev| matches!(ev, Event::Session { session, .. } if session.id == member_a && session.team.is_none())),
        "clearing a team root must emit Event::Session for surviving local members: {:?}",
        res_a.events
    );

    // Case 2: Local team member is archived and cleared while team root survives -> `team_members`
    // row keeps history with `member_session_id = NULL`, and root's cached `team_meta` recomputes
    // (`waiting` drops from 1 to 0) with an emitted `Event::Session`.
    let root_b = begun(&mut store, "Team B root").id;
    let member_b = begun(&mut store, "Team B member").id;
    store.team_mutate(TeamOp::RegisterLocal { root: &root_b, parent: &root_b, member: &member_b }).unwrap();
    store.settle(&member_b, SessionState::Done, "Finished turn.").unwrap();
    store.team_mutate(TeamOp::RefreshForSession { session: &member_b, max_wakes: 24 }).unwrap();
    let before = store.summary(&root_b).unwrap().unwrap().team.expect("root B team meta");
    assert_eq!((before.total_members, before.waiting), (1, 1));

    store.archive(&member_b, true).unwrap();
    let only_member_b = HashSet::from([member_b.clone()]);
    let res_b = store.clear_archived(Some(&only_member_b), &skip).unwrap();
    assert_eq!(res_b.cleared_archived, 1);

    let root_b_row = store.row(&root_b).unwrap();
    let member_row_after: Option<i64> = store
        .db
        .query_row(
            "SELECT member_session_id FROM team_members WHERE root_session_id = ?1 AND member_key = ?2",
            params![root_b_row, &member_b.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(member_row_after, None, "clearing a member must NULL team_members.member_session_id");

    let after = store.summary(&root_b).unwrap().unwrap().team.expect("root B team meta after");
    assert_eq!(
        (after.total_members, after.waiting),
        (1, 0),
        "root B's cached team_meta must recompute waiting from 1 to 0 after member deletion"
    );
    assert!(
        res_b.events.iter().any(|ev| matches!(
            ev,
            Event::Session { session, .. }
                if session.id == root_b && session.team.as_ref().is_some_and(|t| t.waiting == 0)
        )),
        "clearing a member must emit Event::Session for surviving root: {:?}",
        res_b.events
    );

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
