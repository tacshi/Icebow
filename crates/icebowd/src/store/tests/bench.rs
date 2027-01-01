//! How long the store takes over a long history. Run with
//! `cargo test -p icebowd --lib -- --ignored --nocapture store::tests::bench`.

use std::time::{Duration, Instant};

use icebow_proto::{Point, StepDetail, StepFile, StepKind, StepStatus};

use super::*;

const SESSIONS: usize = 500;
const PROJECTS: usize = 8;

/// The middle one of `times` runs of `run`, after one that warms up.
fn middling<T>(times: usize, mut run: impl FnMut() -> T) -> Duration {
    std::hint::black_box(run());
    let mut took: Vec<Duration> = (0..times)
        .map(|_| {
            let begun = Instant::now();
            std::hint::black_box(run());
            begun.elapsed()
        })
        .collect();
    took.sort_unstable();
    took[times / 2]
}

fn step(call: String, kind: StepKind, status: StepStatus, detail: StepDetail) -> Item {
    Item::Step {
        text: "Did it".into(),
        moment: false,
        detail: Some(StepDetail { id: call, kind: Some(kind), status, ..detail }),
    }
}

/// What the item at `n` of the session `of` is: of every ten, four are said, and the rest steps that
/// edit a file or run a command which puts out 4 KB.
fn item(of: usize, n: usize) -> Item {
    let call = format!("call-{of}-{n}");
    match n % 10 {
        0 | 5 => Item::Said {
            delivery: None,
            text: format!("Please look at module {} again, and mind the harbour lights.", (of * 7 + n) % 97),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        },
        4 | 9 => Item::Message {
            text: format!(
                "Turned the crank on part {} of {of}. {}",
                n,
                "The tide tables now agree with the chart. ".repeat(12)
            ),
            turn: (n / 5 + 1) as u64,
        },
        1 | 6 | 8 => step(
            call,
            StepKind::Edit,
            StepStatus::Done,
            StepDetail {
                file: Some(StepFile {
                    path: format!("/code/p{}/src/part{}/file{}.rs", of % PROJECTS, n % 5, (of + n) % 61),
                    lines: None,
                }),
                output: Some("- old line of code\n+ new line of code\n".repeat(50)),
                ..StepDetail::default()
            },
        ),
        _ => {
            let failed = (of + n) % 6 == 0;
            step(
                call,
                StepKind::Command,
                if failed { StepStatus::Failed } else { StepStatus::Done },
                StepDetail {
                    command: Some(format!("cargo test -p part{} -- --nocapture", n % 5)),
                    exit_code: Some(i32::from(failed)),
                    output: Some(format!(
                        "{}error[E{:04}]: mismatched sails\n",
                        "   Compiling a crate of the fleet\n".repeat(120),
                        (of + n) % 500
                    )),
                    ..StepDetail::default()
                },
            )
        }
    }
}

fn long_history(name: &str, items: usize) -> (PathBuf, Store) {
    let (folder, mut store) = fresh(name);
    for n in 0..PROJECTS {
        let path = format!("/code/p{n}");
        let sql = "INSERT INTO projects (name, path, repository) VALUES (?1, ?2, 1)";
        store.db.execute(sql, params![format!("Project {n}"), path]).unwrap();
    }
    for of in 0..SESSIONS {
        let session = begun(&mut store, &format!("Session {of} about the harbour")).id;
        let row = store.row(&session).unwrap();
        let tx = immediate_tx(&mut store.db).unwrap();
        for position in 0..2 {
            let n = (of + position) % PROJECTS;
            let sql = "INSERT INTO session_projects (session_id, position, name, path, origin, branch)
                       VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
            let (name, path) = (format!("Project {n}"), format!("/trees/{}/p{n}", session.0));
            tx.execute(sql, params![row, position as i64, name, path, format!("/code/p{n}"), session.0]).unwrap();
        }
        let link = "INSERT INTO session_github_links (session_id, kind, repo, number, title, url, state, linked_ms)
                    VALUES (?1, 'pull_request', 'ada/tides', ?2, 'Mind the tide', 'https://github.com/ada/tides', 'open', 1)";
        tx.execute(link, params![row, of as i64]).unwrap();
        for n in 0..items {
            put(&tx, row, Seq(n as u64 + 1), &item(of, n)).unwrap();
        }
        tx.execute(
            "UPDATE sessions SET items = ?2, updated_ms = ?3 WHERE id = ?1",
            params![row, items as i64, of as i64],
        )
        .unwrap();
        tx.commit().unwrap();
        if of % 50 != 0 {
            store.settle(&session, SessionState::Done, "Done").unwrap();
        }
    }
    store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    (folder, store)
}

fn measured(items: usize) {
    let (folder, mut store) = long_history(&format!("bench-{items}"), items);
    let database = folder.join("state.sqlite");
    let asking = begun(&mut store, "Asking").id;
    let some: Vec<SessionId> = {
        let mut of = store.db.prepare("SELECT public_id FROM sessions ORDER BY id LIMIT 20").unwrap();
        let ids = of.query_map([], |row| row.get(0).map(SessionId)).unwrap();
        ids.collect::<rusqlite::Result<_>>().unwrap()
    };
    let reach = |project: &str| Reach { asking: asking.0.clone(), project: Some(project.into()), since_ms: 0 };
    println!("{SESSIONS} sessions of {items} items");
    let told = |what: &str, took: Duration| println!("  {what:<34} {:>10.3} ms", took.as_secs_f64() * 1e3);
    told("snapshot", middling(9, || store.snapshot().unwrap()));
    told("recent_snapshot of 40", middling(9, || store.recent_snapshot(None, 40, true).unwrap()));
    told("session_changed", middling(51, || store.session_changed(&asking).unwrap()));
    told("handed, with nothing handed", middling(51, || store.handed(&asking, &[]).unwrap()));
    told("said_in, a rare word", middling(9, || said_in(&database, "crank 77").unwrap()));
    told("said_in, a common word", middling(9, || said_in(&database, "harbour").unwrap()));
    told("said_in, two letters", middling(9, || said_in(&database, "ti").unwrap()));
    told("said_in, a word nobody said", middling(9, || said_in(&database, "zeppelin").unwrap()));
    told("past_found", middling(9, || past_found(&database, "module 42", &reach("Project 1")).unwrap()));
    told("past_changed", middling(9, || past_changed(&database, "src/part1/file7.rs", &reach("Project 1")).unwrap()));
    told(
        "past_failed, with words",
        middling(9, || past_failed(&database, "E0042 sails", &reach("Project 1")).unwrap()),
    );
    told("past_failed, any", middling(9, || past_failed(&database, "", &reach("Project 1")).unwrap()));
    told(
        "turn_steps of 20 sessions",
        middling(9, || some.iter().map(|id| store.turn_steps(id, 2).unwrap().len()).sum::<usize>()),
    );
    told("said of 20 sessions", middling(9, || some.iter().map(|id| store.said(id, 3).unwrap().len()).sum::<usize>()));
    told(
        "has_human_said of 20 sessions",
        middling(9, || some.iter().filter(|id| store.has_human_said(id).unwrap()).count()),
    );
    let point = Point { cursor: "c".into(), fork: true, rewind: true };
    told("point of 20 sessions", middling(9, || some.iter().filter_map(|id| store.point(id, 1).unwrap()).count()));
    let mut marked = 0;
    told(
        "mark_point of 20 sessions",
        middling(9, || {
            marked += 1;
            let point = Point { cursor: format!("c{marked}"), ..point.clone() };
            for id in &some {
                store.mark_point(id, 1, &point).unwrap();
            }
        }),
    );
    let one = |n: usize, store: &mut Store| store.append_any(&asking, &item(SESSIONS, n)).unwrap();
    told("append of a message", middling(201, || one(4, &mut store)));
    told("append of a step with 4 KB", middling(201, || one(3, &mut store)));
    store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    println!("  {:<34} {:>10.1} MB", "the file", std::fs::metadata(&database).unwrap().len() as f64 / 1e6);
    for (table, _) in super::super::searched::TABLES {
        store.db.execute(&format!("DELETE FROM {table}"), []).unwrap();
    }
    drop(store);
    let opening = Instant::now();
    let store = Store::open(&database).unwrap();
    told("first open of one kept before", opening.elapsed());
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
#[ignore = "a benchmark"]
fn a_short_history() {
    measured(20);
}

#[test]
#[ignore = "a benchmark"]
fn a_long_history() {
    measured(200);
}
