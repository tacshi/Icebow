//! Canonical project metadata and observed turn check commands derived from Icebow's recorded
//! session history.

use std::collections::HashSet;

use anyhow::Result;
use icebow_proto::{Item, SessionId, StepKind, StepStatus, checks};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::{Store, as_it_stands};

/// Canonical project identity resolved for a session (mapping worktrees back to their origin root).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ProjectMeta {
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

/// An observed verification command (test/build/lint/format) recorded during a session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ObservedCheck {
    pub kind: &'static str,
    pub command: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_passed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_failed: Option<u64>,
}

/// Result of [`Store::reply_for_turn`]: the session summary plus the matched reply's turn and text.
#[derive(Debug, Clone)]
pub(crate) struct TurnReply {
    pub(crate) summary: icebow_proto::SessionSummary,
    pub(crate) reply: Option<(u64, String)>,
}

/// A step of a turn, in the words it shows under and how it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct TurnStep {
    pub text: String,
    pub status: StepStatus,
}

/// Where the last answer before `turn` is, and of which turn: all of `turn` comes after it. It
/// counts even when it was taken back, as the turns after that number on from it.
fn answer_before(db: &Connection, session_id: i64, turn: u64) -> Result<(i64, u64)> {
    let mut stmt = db.prepare_cached(
        "SELECT seq, json_extract(body, '$.turn') FROM items INDEXED BY said_items
         WHERE substr(body, 1, 12) IN ('{\"item\":\"mes', '{\"item\":\"sai', '{\"item\":\"rew') AND session_id = ?1
           AND substr(body, 1, 12) = '{\"item\":\"mes' AND json_extract(body, '$.turn') < ?2
         ORDER BY seq DESC LIMIT 1",
    )?;
    let turn = i64::try_from(turn).unwrap_or(i64::MAX);
    let found = stmt.query_row(params![session_id, turn], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?))).optional()?;
    Ok(found.map_or((0, 0), |(seq, of)| (seq, u64::try_from(of).unwrap_or(0))))
}

fn load_effective_items(db: &Connection, session_id: i64, from: i64) -> Result<Vec<super::Timed>> {
    let mut stmt = db.prepare("SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq")?;
    let rows = stmt
        .query_map([session_id, from], |r| {
            let seq = icebow_proto::Seq(r.get::<_, i64>(0)? as u64);
            let at = r.get::<_, i64>(1)? as u64;
            let body: String = r.get(2)?;
            Ok((seq, at, body))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let timed: Vec<super::Timed> = rows
        .into_iter()
        .filter_map(|(seq, at, body)| {
            let item = serde_json::from_str::<Item>(&body).ok()?;
            Some(super::Timed { seq, at, item })
        })
        .collect();
    Ok(as_it_stands(timed))
}

/// The items of `target_turn` among `items`, which begin after the answer to turn `answered`, or
/// with the session when that is 0.
fn turn_item_window(items: &[super::Timed], answered: u64, session_turns: u64, target_turn: u64) -> &[super::Timed] {
    if target_turn == 0 {
        return &[];
    }
    let end_idx = if let Some(msg_idx) =
        items.iter().rposition(|t| matches!(&t.item, Item::Message { turn, .. } if *turn == target_turn))
    {
        msg_idx
    } else if target_turn == session_turns {
        items.len()
    } else {
        return &[];
    };

    let mut prev_boundary = 0usize;
    let mut prev_turn = answered;
    for (idx, timed) in items[..end_idx].iter().enumerate() {
        match &timed.item {
            Item::Message { turn: msg_turn, .. } if *msg_turn < target_turn => {
                prev_boundary = idx + 1;
                prev_turn = prev_turn.max(*msg_turn);
            }
            Item::Compacted { .. } => {
                let cmp_turn = prev_turn.saturating_add(1);
                if cmp_turn < target_turn {
                    prev_boundary = idx + 1;
                    prev_turn = cmp_turn;
                }
            }
            _ => {}
        }
    }

    let mut clamped_end = end_idx;
    let mut explicit_start = None;
    let mut said_indices = Vec::new();
    for (offset, timed) in items[prev_boundary..end_idx].iter().enumerate() {
        let idx = prev_boundary + offset;
        if let Item::Said { delivery, .. } = &timed.item {
            if let Some(d) = delivery
                && d.turn > 0
            {
                if d.turn == target_turn && explicit_start.is_none() {
                    explicit_start = Some(idx + 1);
                } else if d.turn > target_turn {
                    clamped_end = idx;
                    break;
                }
                continue;
            }
            said_indices.push(idx);
        }
    }

    let start_idx = if let Some(start) = explicit_start {
        start
    } else {
        let turns_delta = target_turn.saturating_sub(prev_turn).max(1);
        if prev_turn == 0 {
            if target_turn == 1 || said_indices.is_empty() {
                prev_boundary
            } else {
                let pick = (turns_delta as usize - 2).min(said_indices.len() - 1);
                said_indices[pick] + 1
            }
        } else if said_indices.is_empty() {
            prev_boundary
        } else {
            let pick = (turns_delta as usize - 1).min(said_indices.len() - 1);
            said_indices[pick] + 1
        }
    };

    if start_idx >= clamped_end { &[] } else { &items[start_idx..clamped_end] }
}
impl Store {
    /// Canonical project metadata for `session`, mapping worktree checkouts back to their origin
    /// project root so plugins and shared intelligence never split or collide on worktree paths.
    pub(crate) fn session_projects_meta(&self, session: &SessionId) -> Result<Vec<ProjectMeta>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare(
            "SELECT COALESCE(sp.origin, sp.path), COALESCE(p.name, sp.name)
             FROM session_projects sp
             LEFT JOIN projects p ON p.path = COALESCE(sp.origin, sp.path)
             WHERE sp.session_id = ?1
             ORDER BY sp.position",
        )?;
        let rows = stmt
            .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (path, name) in rows {
            if seen.insert(path.clone()) {
                let slug = self.branches.get(&path).and_then(|r| r.slug.clone());
                out.push(ProjectMeta { path, name, slug });
            }
        }
        Ok(out)
    }

    /// All registered projects on this host with their canonical path, name, and GitHub slug.
    pub(crate) fn all_projects_meta(&self) -> Result<Vec<ProjectMeta>> {
        let mut stmt = self.db.prepare("SELECT path, name FROM projects ORDER BY id")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(path, name)| {
                let slug = self.branches.get(&path).and_then(|r| r.slug.clone());
                ProjectMeta { path, name, slug }
            })
            .collect())
    }

    /// Observed check commands (latest run per normalized command) executed during `turn` of `session`,
    /// preserving checks across mid-turn steers and automatic retry continuations while isolating
    /// earlier completed, compacted, or stopped turns.
    pub(crate) fn turn_checks(&self, session: &SessionId, turn: u64) -> Result<Vec<ObservedCheck>> {
        if turn == 0 {
            return Ok(Vec::new());
        }
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let session_turns = self.turn(session).unwrap_or(turn);
        let items = load_effective_items(&self.db, id, 0)?;
        let window = turn_item_window(&items, 0, session_turns, turn);
        let mut raw_checks: Vec<(Option<String>, Option<String>, ObservedCheck)> = Vec::new();
        for timed in window {
            let Item::Step { detail: Some(detail), .. } = &timed.item else { continue };
            if detail.kind != Some(StepKind::Command) {
                continue;
            }
            let Some(raw_cmd) = detail.command.as_deref() else { continue };
            let Some(kind) = checks::check_kind(raw_cmd) else { continue };
            let Some(command) = checks::normalize_check_command(raw_cmd) else { continue };
            let passed = detail.status == StepStatus::Done && detail.exit_code == Some(0);
            let counts = checks::test_counts(detail, kind);
            raw_checks.push((
                detail.computer.clone(),
                detail.cwd.clone(),
                ObservedCheck {
                    kind,
                    command,
                    passed,
                    exit_code: detail.exit_code,
                    test_passed: counts.map(|(p, _)| p),
                    test_failed: counts.map(|(_, f)| f),
                },
            ));
        }
        // Keep only the latest run per (computer, cwd, normalized command) so red->green retries
        // reflect the final observed outcome.
        let mut seen = HashSet::new();
        let mut latest = Vec::new();
        for (computer, cwd, check) in raw_checks.into_iter().rev() {
            if seen.insert((computer, cwd, check.command.clone())) {
                latest.push(check);
            }
        }
        latest.reverse();
        Ok(latest)
    }

    /// The steps `turn` of `session` has taken, oldest first, each as its latest update left it.
    pub(crate) fn turn_steps(&self, session: &SessionId, turn: u64) -> Result<Vec<TurnStep>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let (from, answered) = answer_before(&self.db, id, turn)?;
        let items = load_effective_items(&self.db, id, from)?;
        let mut steps: Vec<(&str, TurnStep)> = Vec::new();
        for timed in turn_item_window(&items, answered, self.turn(session)?, turn) {
            let Item::Step { text, detail, .. } = &timed.item else { continue };
            let call = detail.as_ref().map_or("", |detail| detail.id.as_str());
            let status = detail.as_ref().map_or(StepStatus::Done, |detail| detail.status);
            match steps.iter_mut().rfind(|(of, _)| !call.is_empty() && *of == call) {
                Some((_, step)) => {
                    step.status = status;
                    if !text.is_empty() {
                        step.text.clone_from(text);
                    }
                }
                None => steps.push((call, TurnStep { text: text.clone(), status })),
            }
        }
        Ok(steps.into_iter().map(|(_, step)| step).collect())
    }

    /// Looks up one reply in `session`: the `Item::Message` for `want_turn`, or when `None`, the
    /// latest `Item::Message` (falling back to the latest `Item::Note`). Returns `Ok(None)` when
    /// `session` does not exist.
    pub(crate) fn reply_for_turn(&self, session: &SessionId, want_turn: Option<u64>) -> Result<Option<TurnReply>> {
        let Some(summary) = self.summary(session)? else {
            return Ok(None);
        };
        let items = self.conversation(session)?;
        let reply = match want_turn {
            Some(want) => items.iter().rev().find_map(|timed| match &timed.item {
                Item::Message { text, turn } if *turn == want => Some((*turn, text.clone())),
                _ => None,
            }),
            None => items
                .iter()
                .rev()
                .find_map(|timed| match &timed.item {
                    Item::Message { text, turn } => Some((*turn, text.clone())),
                    _ => None,
                })
                .or_else(|| {
                    items.iter().rev().find_map(|timed| match &timed.item {
                        Item::Note { text } => Some((summary.turns, text.clone())),
                        _ => None,
                    })
                }),
        };
        Ok(Some(TurnReply { summary, reply }))
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Project, SessionState, StepDetail};

    use super::*;
    use crate::{
        projects::Folder,
        store::{Repository, Taken},
    };

    fn test_store(name: &str) -> (std::path::PathBuf, Store) {
        let path = std::env::temp_dir().join(format!("icebow-intel-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        (path, store)
    }

    fn add_project(store: &mut Store, name: &str, dir: &str, slug: Option<&str>) -> Project {
        let folder = Folder {
            path: std::path::PathBuf::from(dir),
            repository: true,
            branch: Some("main".into()),
            slug: slug.map(str::to_owned),
            forge: slug.map(|_| icebow_proto::ForgeKind::GitHub),
            forge_host: slug.map(|_| "github.com".to_owned()),
        };
        let event = store.add_project(name, &folder).unwrap();
        if let Some(slug) = slug {
            store.branches.insert(
                dir.to_owned(),
                Repository {
                    branch: Some("main".into()),
                    slug: Some(slug.into()),
                    forge: Some(icebow_proto::ForgeKind::GitHub),
                    forge_host: Some("github.com".into()),
                },
            );
        }
        let Some(icebow_proto::Event::Projects { projects, .. }) = event else { panic!("expected Projects") };
        projects.into_iter().find(|p| p.path == dir).unwrap()
    }

    fn start_session(store: &mut Store, title: &str, projects: &[Project]) -> SessionId {
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let icebow_proto::Event::Session { session, .. } =
            store.start(title, "Starting", projects, taken, None).unwrap()
        else {
            panic!("expected Session")
        };
        session.id
    }

    #[test]
    fn turn_checks_and_session_projects_meta_report_counts_and_slug() {
        let (db_path, mut store) = test_store("summary");
        let proj_a = add_project(&mut store, "icebow", "/code/acme/icebow", Some("acme/icebow"));

        let s1 = start_session(&mut store, "Fix keyboard layout", std::slice::from_ref(&proj_a));
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo test -p icebowd".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some(r#"/bin/zsh -lc "cargo test -p icebowd 2>&1""#.into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        output: Some("test result: ok. 5 passed; 0 failed; 0 ignored".into()),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo clippy".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo clippy".into()),
                        status: StepStatus::Failed,
                        exit_code: Some(101),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();

        let checks = store.turn_checks(&s1, 1).unwrap();
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().any(|c| c.command == "cargo test -p icebowd" && c.passed && c.test_passed == Some(5)));
        assert!(checks.iter().any(|c| c.command == "cargo clippy" && !c.passed));

        let meta = store.session_projects_meta(&s1).unwrap();
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].path, "/code/acme/icebow");
        assert_eq!(meta[0].slug.as_deref(), Some("acme/icebow"));

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn turn_steps_are_those_of_one_turn_each_as_its_latest_update_left_it() {
        let (db_path, mut store) = test_store("steps");
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let session = start_session(&mut store, "Tidy up", &[]);
        let step = |text: &str, call: &str, status: StepStatus| Item::Step {
            text: text.into(),
            moment: false,
            detail: Some(StepDetail { id: call.into(), status, ..Default::default() }),
        };
        let said = |text: &str| Item::Said {
            delivery: None,
            text: text.into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        let took = |store: &Store, turn: u64| -> Vec<(String, StepStatus)> {
            store.turn_steps(&session, turn).unwrap().into_iter().map(|step| (step.text, step.status)).collect()
        };

        store.append(&session, &step("List files", "a", StepStatus::Running), None).unwrap();
        store.append(&session, &step("Run tests", "b", StepStatus::Running), None).unwrap();
        store.append(&session, &step("", "a", StepStatus::Done), None).unwrap();
        store.append(&session, &Item::Note { text: "Two to go.".into() }, None).unwrap();
        let first = vec![("List files".to_owned(), StepStatus::Done), ("Run tests".to_owned(), StepStatus::Running)];
        assert_eq!(took(&store, 1), first);

        store.append(&session, &Item::Message { text: "Tidy.".into(), turn: 1 }, None).unwrap();
        store.settle(&session, SessionState::Done, "Tidy.").unwrap();
        store.again(&session, said("Go on"), "Starting", taken, None).unwrap();
        assert_eq!(took(&store, 2), vec![], "a turn that has just begun has none of the turn before");
        store.append(&session, &step("Read notes", "a", StepStatus::Failed), None).unwrap();
        assert_eq!(took(&store, 2), vec![("Read notes".to_owned(), StepStatus::Failed)]);
        assert_eq!(took(&store, 1), first, "a turn that is over keeps its own");

        // The answer to the second turn is taken back with it, and the third is steered while it runs.
        store.append(&session, &Item::Message { text: "Read.".into(), turn: 2 }, None).unwrap();
        store.settle(&session, SessionState::Done, "Read.").unwrap();
        let second = store.conversation(&session).unwrap();
        let second = second.iter().find(|timed| matches!(timed.item, Item::Said { .. })).unwrap().seq.0;
        store.rewind(&session, second).unwrap();
        store.again(&session, said("Do it another way"), "Starting", taken, None).unwrap();
        store.append(&session, &step("Look around", "c", StepStatus::Done), None).unwrap();
        store.steer(&session, None, &said("And quickly"), 0).unwrap();
        store.append(&session, &step("Write notes", "d", StepStatus::Running), None).unwrap();
        let third = vec![("Look around".to_owned(), StepStatus::Done), ("Write notes".to_owned(), StepStatus::Running)];
        assert_eq!(took(&store, 3), third, "all of a turn that comes after one taken back");

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn turn_checks_handle_steers_retries_compaction_and_later_failures() {
        let (db_path, mut store) = test_store("boundaries");
        let proj = add_project(&mut store, "icebow", "/code/acme/icebow", Some("acme/icebow"));
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };

        // Session 1: `cargo build` passes first, then fails later in the same session -> must NOT be advertised!
        // Meanwhile `cd /Users/ada/.icebow/worktrees/w1/icebow && cargo fmt --all --check` passes -> normalized portable check!
        let s1 = start_session(&mut store, "Check regressions", std::slice::from_ref(&proj));
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo build".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo build".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        // Mid-turn steer during turn 1 (does not bump `turns`).
        let steer_said = Item::Said {
            delivery: None,
            text: "Also check fmt".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        store.steer(&s1, None, &steer_said, 0).unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo fmt".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some(
                            "cd /Users/ada/.icebow/worktrees/w1/icebow && cargo fmt --all --check 2>&1".into(),
                        ),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo build".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo build".into()),
                        status: StepStatus::Failed,
                        exit_code: Some(101),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store.append(&s1, &Item::Message { text: "Build regressed.".into(), turn: 1 }, None).unwrap();
        store.settle(&s1, SessionState::Done, "Build regressed.").unwrap();

        // Turn 1 checks include both pre-steer (overridden by post-steer build failure) and post-steer fmt!
        let t1_checks = store.turn_checks(&s1, 1).unwrap();
        assert_eq!(t1_checks.len(), 2, "{t1_checks:?}");
        assert!(t1_checks.iter().any(|c| c.command == "cargo fmt --all --check" && c.passed));
        assert!(t1_checks.iter().any(|c| c.command == "cargo build" && !c.passed));

        // Now test Turn 2 -> automatic retry Turn 3 (`continues = true`) -> Compaction -> Turn 5 on s1.
        let turn2_said = Item::Said {
            delivery: None,
            text: "Fix build and test".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        store.again(&s1, turn2_said, "Starting", taken, None).unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "make check".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("make check".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store.settle(&s1, SessionState::Stopped, "Interrupted").unwrap();

        // Priority 4 automatic retry (`continues = true`: `Item::Step` moment, bumps turns to 3 without `Item::Said`).
        store
            .again(
                &s1,
                Item::Step { text: "Retrying turn".into(), moment: true, detail: None },
                "Retrying",
                taken,
                None,
            )
            .unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo test".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo test".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store.append(&s1, &Item::Message { text: "Recovered and passed.".into(), turn: 3 }, None).unwrap();
        store.settle(&s1, SessionState::Done, "Recovered and passed.").unwrap();

        // Turn 3 preserves `make check` from interrupted Turn 2 alongside `cargo test` from Turn 3, excluding Turn 1's `cargo fmt`.
        let t3_checks = store.turn_checks(&s1, 3).unwrap();
        let t3_cmds: Vec<&str> = t3_checks.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(t3_cmds, vec!["make check", "cargo test"]);

        // Compaction followed by a new turn does not leak pre-compaction checks.
        store
            .append_any(
                &s1,
                &Item::Compacted {
                    id: "c1".into(),
                    status: icebow_proto::CompactionStatus::Completed,
                    trigger: icebow_proto::CompactionTrigger::Manual,
                    before_tokens: Some(100),
                    after_tokens: Some(20),
                    summary: "Compacted".into(),
                    error: None,
                },
            )
            .unwrap();
        let post_cmp_said = Item::Said {
            delivery: None,
            text: "Quick Q&A after compaction".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        store.again(&s1, post_cmp_said, "Starting", taken, None).unwrap();
        let t_after = store.turn(&s1).unwrap();
        store.append(&s1, &Item::Message { text: "Answered.".into(), turn: t_after }, None).unwrap();
        assert!(store.turn_checks(&s1, t_after).unwrap().is_empty());

        // Inline env secrets in check commands never leak into `turn_checks`.
        let s_retry = start_session(&mut store, "Flaky worker", std::slice::from_ref(&proj));
        store
            .append(
                &s_retry,
                &Item::Step {
                    text: "cargo test".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("OPENAI_API_KEY=sk-secret1234567890 cargo test --lib".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        let retry_checks = store.turn_checks(&s_retry, 1).unwrap();
        assert_eq!(retry_checks.len(), 1);
        assert_eq!(retry_checks[0].command, "cargo test --lib");

        let _ = std::fs::remove_file(&db_path);
    }
}
