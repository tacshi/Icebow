//! What can be found again without going through every item: what was said, which files were changed or
//! named in a command, and what failed. It is kept as each item is, and has nothing that was taken back.
//!
//! Each text is looked for by every three letters in a row of it, in small letters where case does not
//! count. `messages_fts` knows where in a text they are, and so finds just what has the words; the
//! others find what may have them, to be looked at.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::Result;
use icebow_proto::{Item, StepDetail, StepKind, StepStatus, clean_message_text};
use rusqlite::{Connection, Transaction, params, params_from_iter, types::Value};

/// How many letters a word needs to be looked for by them.
const LETTERS: usize = 3;
/// The most of a long text that is asked for.
const ASKED: usize = 64;
/// What a failed step is kept with, as is one that something in it failed of.
const FAILED: &str = r#""status":"failed""#;

/// The tables that what can be found is kept in, each with its column for the place of the item it is of.
pub(in crate::store) const TABLES: [(&str, &str); 5] = [
    ("messages_fts", "rowid"),
    ("step_edits", "place"),
    ("step_commands_fts", "rowid"),
    ("step_failures", "place"),
    ("step_failures_fts", "rowid"),
];

/// The place of an item among those of all sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::store) struct Spot {
    /// The session's row.
    pub session: i64,
    pub seq: u64,
}

impl Spot {
    fn row(self) -> i64 {
        (self.session << 32) | i64::from(u32::try_from(self.seq).unwrap_or(u32::MAX))
    }

    fn at(row: i64) -> Self {
        Self { session: row >> 32, seq: (row & i64::from(u32::MAX)) as u64 }
    }
}

/// A step that was kept as failed.
#[derive(Debug, Clone)]
pub(in crate::store) struct Failure {
    pub spot: Spot,
    pub at_ms: u64,
    /// The call it was, by which its updates go; empty for a step that gets none.
    call: String,
    /// Whether the step itself failed, rather than something in it.
    itself: bool,
}

/// What a step that failed ran, or else was, and what it put out.
pub(in crate::store) fn what_failed(text: &str, detail: &StepDetail) -> String {
    format!("{}\n{}", detail.command.as_deref().unwrap_or(text), detail.output.as_deref().unwrap_or_default())
}

fn letters_of(text: &str) -> String {
    // What asks for a text ends at a NUL.
    text.replace('\0', "\u{fffd}")
}

fn name_of(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default()
}

/// Keeps what is to be found of the `item` at `spot`, which is kept as `body`.
pub(in crate::store) fn keep(tx: &Transaction<'_>, spot: Spot, at_ms: u64, item: &Item, body: &str) -> Result<()> {
    let text = |into: &str, text: &str| -> Result<()> {
        if !text.is_empty() {
            let put = format!("INSERT INTO {into} (rowid, text) VALUES (?1, ?2)");
            tx.prepare_cached(&put)?.execute(params![spot.row(), letters_of(text)])?;
        }
        Ok(())
    };
    match item {
        Item::Said { text: said, .. } | Item::Message { text: said, .. } => {
            text("messages_fts", &clean_message_text(said).to_lowercase())
        }
        Item::Rewound { to } => {
            forget_between(tx, Spot { seq: *to, ..spot }, Spot { seq: spot.seq.saturating_sub(1), ..spot })
        }
        Item::Step { text: step, detail: Some(detail), .. } => {
            if let Some(file) = detail.file.as_ref().filter(|_| detail.kind == Some(StepKind::Edit)) {
                tx.prepare_cached("INSERT INTO step_edits (place, name) VALUES (?1, ?2)")?
                    .execute(params![spot.row(), name_of(&file.path)])?;
            }
            text("step_commands_fts", detail.command.as_deref().unwrap_or_default())?;
            if !body.contains(FAILED) {
                return Ok(());
            }
            let itself = detail.status == StepStatus::Failed;
            tx.prepare_cached("INSERT INTO step_failures (place, at_ms, call, itself) VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![spot.row(), at_ms as i64, detail.id, itself])?;
            if itself { text("step_failures_fts", &what_failed(step, detail).to_lowercase()) } else { Ok(()) }
        }
        _ => Ok(()),
    }
}

fn forget_between(tx: &Transaction<'_>, from: Spot, to: Spot) -> Result<()> {
    for (table, place) in TABLES {
        let forget = format!("DELETE FROM {table} WHERE {place} BETWEEN ?1 AND ?2");
        tx.prepare_cached(&forget)?.execute([from.row(), to.row()])?;
    }
    Ok(())
}

/// Lets go of all that is to be found of `session`.
pub(in crate::store) fn forget(tx: &Transaction<'_>, session: i64) -> Result<()> {
    forget_between(tx, Spot { session, seq: 0 }, Spot { session, seq: u64::MAX })
}

/// Lets go of all that is to be found.
pub(in crate::store) fn forget_all(tx: &Transaction<'_>) -> Result<()> {
    for (table, _) in TABLES {
        tx.execute(&format!("DELETE FROM {table}"), [])?;
    }
    Ok(())
}

/// Whether every item that is kept can be found, as was noted once all had been gone through. The note
/// goes where one of the tables has to be made again.
pub(in crate::store) fn has_all(db: &Connection) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'searched')", [], |row| row.get(0))?)
}

/// Notes that every item can be found, in the change that had them be.
pub(in crate::store) fn now_has_all(tx: &Transaction<'_>) -> Result<()> {
    tx.execute("INSERT OR REPLACE INTO meta (key, value) VALUES ('searched', 1)", [])?;
    Ok(())
}

/// What asks for the texts with `part` in them, by every three letters in a row: none for a part too
/// short to have any.
fn asked_by_letters(part: &str) -> Option<String> {
    let part: Vec<char> = letters_of(part).chars().collect();
    let asked: BTreeSet<String> = part.windows(LETTERS).take(ASKED).map(|three| quoted(three.iter())).collect();
    (!asked.is_empty()).then(|| asked.into_iter().collect::<Vec<_>>().join(" AND "))
}

fn quoted<'a>(letters: impl Iterator<Item = &'a char>) -> String {
    format!("\"{}\"", letters.collect::<String>().replace('"', "\"\""))
}

fn spots(db: &Connection, asked: &str, of: Vec<Value>) -> Result<Vec<Spot>> {
    let mut asked = db.prepare_cached(asked)?;
    let rows = asked.query_map(params_from_iter(of), |row| row.get(0).map(Spot::at))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Where every one of `words`, in small letters, was said in one message, the earliest first.
pub(in crate::store) fn saying(db: &Connection, words: &[String]) -> Result<Vec<Spot>> {
    let (long, short): (Vec<_>, Vec<_>) =
        words.iter().map(|word| letters_of(word)).partition(|word| word.chars().count() >= LETTERS);
    let (mut asked, mut of) = (Vec::new(), Vec::new());
    if !long.is_empty() {
        asked.push("messages_fts MATCH ?".to_owned());
        let long: Vec<String> = long.iter().map(|word| format!("\"{}\"", word.replace('"', "\"\""))).collect();
        of.push(long.join(" AND ").into());
    }
    for word in short {
        asked.push("instr(text, ?)".to_owned());
        of.push(word.into());
    }
    spots(db, &format!("SELECT rowid FROM messages_fts WHERE {} ORDER BY rowid", asked.join(" AND ")), of)
}

/// Where a file called `name` was changed, or was to be, the earliest first.
pub(in crate::store) fn changing(db: &Connection, name: &str) -> Result<Vec<Spot>> {
    spots(db, "SELECT place FROM step_edits WHERE name = ?1 ORDER BY place", vec![name.to_owned().into()])
}

/// Where steps may have `part` in the command they ran, the earliest first.
pub(in crate::store) fn naming(db: &Connection, part: &str) -> Result<Vec<Spot>> {
    match asked_by_letters(part) {
        Some(asked) => {
            let found = "SELECT rowid FROM step_commands_fts WHERE step_commands_fts MATCH ?1 ORDER BY rowid";
            spots(db, found, vec![asked.into()])
        }
        None => spots(db, "SELECT rowid FROM step_commands_fts ORDER BY rowid", Vec::new()),
    }
}

/// The steps that failed, each once as it was last kept so, a session's in the order they were first
/// taken. With `words`, in small letters, only those that may have all of them in what they ran or put
/// out.
pub(in crate::store) fn failing(db: &Connection, words: &[String]) -> Result<Vec<Failure>> {
    let mut of = db.prepare_cached("SELECT place, at_ms, call, itself FROM step_failures ORDER BY place")?;
    let all = of.query_map([], |row| {
        let at_ms = row.get::<_, i64>(1)?.try_into().unwrap_or(0);
        Ok(Failure { spot: Spot::at(row.get(0)?), at_ms, call: row.get(2)?, itself: row.get(3)? })
    })?;
    let mut last: Vec<Failure> = Vec::new();
    let mut known: HashMap<(i64, String), usize> = HashMap::new();
    for one in all {
        let one = one?;
        let nth = match one.call.as_str() {
            "" => last.len(),
            call => *known.entry((one.spot.session, call.to_owned())).or_insert(last.len()),
        };
        if nth < last.len() { last[nth] = one } else { last.push(one) }
    }
    last.retain(|one| one.itself);
    let asked: Vec<String> = words.iter().filter_map(|word| asked_by_letters(word)).collect();
    if !asked.is_empty() {
        let found = "SELECT rowid FROM step_failures_fts WHERE step_failures_fts MATCH ?1";
        let having: HashSet<Spot> = spots(db, found, vec![asked.join(" AND ").into()])?.into_iter().collect();
        last.retain(|one| having.contains(&one.spot));
    }
    Ok(last)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Event, SessionId, StepFile};

    use super::*;
    use crate::store::{Store, Taken, items::assert_in_step, said_in};

    fn store(name: &str) -> (std::path::PathBuf, Store) {
        let home = std::env::temp_dir().join(format!("icebow-searched-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let store = Store::open(&home.join("state.sqlite")).unwrap();
        (home, store)
    }

    fn said(text: &str) -> Item {
        Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() }
    }

    fn step(call: &str, kind: StepKind, status: StepStatus, detail: StepDetail) -> Item {
        let detail = Some(StepDetail { id: call.into(), kind: Some(kind), status, ..detail });
        Item::Step { text: "Did it".into(), moment: false, detail }
    }

    /// A session with something of each kind to find, and the place of what was said last in it.
    fn worked(store: &mut Store, title: &str) -> (SessionId, u64) {
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Event::Session { session, .. } = store.start(title, "Starting", &[], taken, None).unwrap() else {
            panic!("a session begins")
        };
        let edit = |status| {
            let file = Some(StepFile { path: r"C:\code\tides\table.rs".into(), lines: None });
            step("edit", StepKind::Edit, status, StepDetail { file, ..StepDetail::default() })
        };
        let ran = |call: &str, status, output: &str| {
            let (command, output) = (Some("cargo test tides".into()), Some(output.into()));
            step(call, StepKind::Command, status, StepDetail { command, output, ..StepDetail::default() })
        };
        let mut last = 0;
        for item in [
            said("When does the tide turn?"),
            edit(StepStatus::Running),
            edit(StepStatus::Done),
            ran("once", StepStatus::Failed, "error: the TIDE is out"),
            ran("once", StepStatus::Done, "ok"),
            ran("twice", StepStatus::Failed, "error: no tide at all"),
            Item::Message { text: "**At noon**, by the tide table.".into(), turn: 1 },
            said("And the ebb tide?"),
            ran("later", StepStatus::Failed, "error: tide tables differ"),
        ] {
            let put = store.append_any(&session.id, &item).unwrap().unwrap().0;
            if matches!(put.item, Item::Said { .. }) {
                last = put.seq.0;
            }
        }
        (session.id, last)
    }

    #[test]
    fn what_can_be_found_goes_along_with_all_that_happens_to_a_session() {
        let (home, mut store) = store("in-step");
        let (one, last) = worked(&mut store, "Tides");
        let (other, _) = worked(&mut store, "Ebbs");
        let row = |store: &Store, of: &SessionId| store.row(of).unwrap();
        assert_in_step(&mut store.db);
        let placed = |spots: Vec<Spot>, of: i64| spots.iter().filter(|spot| spot.session == of).count();
        let of = row(&store, &one);
        assert_eq!(placed(saying(&store.db, &["tide".into()]).unwrap(), of), 3);
        assert_eq!(placed(changing(&store.db, "table.rs").unwrap(), of), 2, "each time it was told of");
        assert_eq!(placed(naming(&store.db, "test tides").unwrap(), of), 4);
        let failed = |store: &Store, words: &[&str]| -> Vec<(i64, String)> {
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            let of = failing(&store.db, &words).unwrap();
            of.into_iter().map(|one| (one.spot.session, one.call)).collect()
        };
        // That it went well later is not among what failed, where it is still the failure it was.
        let calls: Vec<String> = failed(&store, &[]).into_iter().filter(|one| one.0 == of).map(|one| one.1).collect();
        assert_eq!(calls, ["once", "twice", "later"]);
        assert_eq!(failed(&store, &["differ", "tide"]).len(), 2, "one in each session");

        store.settle(&one, icebow_proto::SessionState::Done, "Done.").unwrap();
        store.rewind(&one, last).unwrap();
        assert_in_step(&mut store.db);
        assert_eq!(placed(saying(&store.db, &["tide".into()]).unwrap(), of), 2, "what was taken back is gone");
        assert_eq!(failed(&store, &["differ"]), [(row(&store, &other), "later".to_owned())]);

        store.archive(&one, true).unwrap();
        store.clear_archived(None, &std::collections::HashSet::new()).unwrap();
        assert_in_step(&mut store.db);
        assert_eq!(placed(saying(&store.db, &["tide".into()]).unwrap(), of), 0);
        drop(store);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn what_was_kept_before_anything_could_be_found_so_is_found_from_the_next_start() {
        let (home, mut store) = store("filled");
        let (session, last) = worked(&mut store, "Tides");
        store.settle(&session, icebow_proto::SessionState::Done, "Done.").unwrap();
        store.rewind(&session, last).unwrap();
        for (table, _) in TABLES {
            store.db.execute(&format!("DROP TABLE {table}"), []).unwrap();
        }
        drop(store);
        let database = home.join("state.sqlite");
        let mut store = Store::open(&database).unwrap();
        assert_in_step(&mut store.db);
        assert_eq!(said_in(&database, "noon").unwrap().len(), 1);
        assert_eq!(said_in(&database, "ebb").unwrap(), [], "it was taken back");
        drop(store);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn all_is_gone_through_once_and_again_only_where_something_to_find_by_is_missing() {
        let (home, mut store) = store("filled-once");
        let (session, _) = worked(&mut store, "Tides");
        let row = store.row(&session).unwrap();
        drop(store);
        let database = home.join("state.sqlite");
        let found = |store: &Store| saying(&store.db, &["unheard".into()]).unwrap().len();
        // Kept so that nothing finds it, as it tells whether all was gone through.
        let body = serde_json::to_string(&said("Unheard of")).unwrap();
        let beside = Connection::open(&database).unwrap();
        let put = "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, 1000, ?2, 1)";
        beside.execute(put, params![row, body]).unwrap();
        beside.execute_batch("DELETE FROM messages_fts; DELETE FROM step_edits; DELETE FROM step_failures").unwrap();
        beside.execute_batch("DELETE FROM step_commands_fts; DELETE FROM step_failures_fts").unwrap();
        drop(beside);
        let store = Store::open(&database).unwrap();
        assert_eq!(found(&store), 0, "that nothing is found does not have all gone through at each start");
        for (table, _) in TABLES {
            store.db.execute(&format!("DROP TABLE {table}"), []).unwrap();
            let mut again = Store::open(&database).unwrap();
            assert_in_step(&mut again.db);
            assert_eq!(found(&again), 1, "{table}");
        }
        drop(store);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn words_are_found_whatever_they_are_made_of() {
        let (home, mut store) = store("words");
        let (session, _) = worked(&mut store, "Tides");
        let text = "Set \"HIGH\" to 潮位表 (4 m) or %_* AND 'NOT' — straße";
        store.append_any(&session, &said(text)).unwrap();
        let count = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
            saying(&store.db, &words).unwrap().len()
        };
        for words in [
            &["\"high\""][..],
            &["潮位表"],
            &["位"],
            &["位表"],
            &["%_*"],
            &["and", "'not'"],
            &["4", "m)"],
            &["STRASSE"],
            &["straße", "—"],
            &["set \"high"],
        ] {
            let all = text.to_lowercase();
            let has = words.iter().all(|word| all.contains(&word.to_lowercase()));
            assert_eq!(count(words), usize::from(has), "{words:?}");
        }
        drop(store);
        let _ = std::fs::remove_dir_all(home);
    }
}
