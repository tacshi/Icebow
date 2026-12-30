//! What agents did in earlier sessions: which of them changed a file, and which hit a failure.

use std::{cmp::Reverse, collections::HashSet, path::Path};

use anyhow::{Context, Result};
use icebow_proto::{Item, StepDetail, StepKind, StepStatus};
use rusqlite::{Connection, params};

use super::{
    EXCERPT, PastFound, PastSession, Reach,
    scope::{Hit, Scope},
};
use crate::{
    machine::vault::hiding::without_secrets,
    store::words::{excerpt, has_all, reader, words_of},
};

/// How many sessions are named that only named the file in a command.
const NAMING: usize = 5;
/// The most shown of a command that failed, in characters.
const COMMAND: usize = 300;

/// How a session changed a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PastChange {
    /// Its path in the repository.
    pub path: String,
    pub times: usize,
    /// The place of the last change.
    pub seq: u64,
}

#[derive(Debug)]
pub(crate) struct PastChanges {
    pub found: PastFound<PastChange>,
    /// The latest sessions with no change to it on record that named it in a command, which may have
    /// changed it too, and how many more did.
    pub naming: Vec<PastSession>,
    pub naming_more: usize,
}

/// The last failure in a session that has the words looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PastFailure {
    pub seq: u64,
    /// How many of its failures have them.
    pub times: usize,
    /// The command that failed, or else what the step was.
    pub what: String,
    pub exit_code: Option<i32>,
    pub excerpt: String,
}

struct Step {
    seq: u64,
    at_ms: u64,
    text: String,
    detail: StepDetail,
}

/// The session whose steps are being gathered.
struct Going {
    row: i64,
    session: String,
    back: Vec<(u64, u64)>,
    steps: Vec<Step>,
}

/// Goes through the sessions listed on their own, giving `each` the steps of one that are kept with
/// `mark` in them: each step once, as it ended, and none that was taken back.
fn each_session(db: &Connection, mark: &str, mut each: impl FnMut(String, Vec<Step>)) -> Result<()> {
    let mut of = db.prepare(
        "SELECT s.id, COALESCE(s.public_id, 'w' || s.id), i.seq, i.at_ms, i.body
         FROM sessions s JOIN items i ON i.session_id = s.id
         WHERE s.archived = 0 AND s.role_meta IS NULL
           AND substr(i.body, 1, 12) = '{\"item\":\"ste' AND instr(i.body, ?1)
         ORDER BY s.id, i.seq",
    )?;
    let mut rows = of.query([mark])?;
    let mut going: Option<Going> = None;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        if going.as_ref().is_none_or(|of| of.row != id) {
            let next = Going { row: id, session: row.get(1)?, back: taken_back(db, id)?, steps: Vec::new() };
            if let Some(whole) = going.replace(next) {
                each(whole.session, whole.steps);
            }
        }
        let Some(Going { back, steps, .. }) = going.as_mut() else { continue };
        let number = |at: usize| Ok::<u64, rusqlite::Error>(row.get::<_, i64>(at)?.try_into().unwrap_or(0));
        let seq = number(2)?;
        if back.iter().any(|(to, by)| (*to..*by).contains(&seq)) {
            continue;
        }
        let Ok(Item::Step { text, detail: Some(detail), .. }) = serde_json::from_str(&row.get::<_, String>(4)?) else {
            continue;
        };
        let step = Step { seq, at_ms: number(3)?, text, detail };
        match steps.iter_mut().rfind(|was| !was.detail.id.is_empty() && was.detail.id == step.detail.id) {
            Some(was) => *was = step,
            None => steps.push(step),
        }
    }
    if let Some(last) = going {
        each(last.session, last.steps);
    }
    Ok(())
}

/// What the person took back in a session: from which place, and up to where it did so.
fn taken_back(db: &Connection, session: i64) -> Result<Vec<(u64, u64)>> {
    let mut of = db.prepare_cached(
        "SELECT seq, body FROM items INDEXED BY said_items
         WHERE substr(body, 1, 12) IN ('{\"item\":\"mes', '{\"item\":\"sai', '{\"item\":\"rew') AND session_id = ?1
           AND substr(body, 1, 12) = '{\"item\":\"rew'",
    )?;
    let rows = of.query_map(params![session], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
    let mut back = Vec::new();
    for row in rows {
        let (seq, body) = row?;
        if let Ok(Item::Rewound { to }) = serde_json::from_str(&body) {
            back.push((to, seq.try_into().unwrap_or(0)));
        }
    }
    Ok(back)
}

/// The latest sessions within `reach` that changed `file`, given by its path in the repository or in
/// full. Where none did, files are found that the path is the end of.
pub(crate) fn past_changed(path: &Path, file: &str, reach: &Reach) -> Result<PastChanges> {
    let db = reader(path)?;
    let scope = Scope::of(&db, reach)?;
    let wanted = scope.wanted(file).with_context(|| {
        format!("`{file}` is no file in a folder of that project. Give its path in the repository.")
    })?;
    let name = wanted.rsplit('/').next().unwrap_or_default();
    // As it is written within what is kept, without the quotes around it.
    let mark = serde_json::to_string(name)?;
    let end = format!("/{wanted}");

    let (mut exact, mut ending, mut naming) = (Vec::new(), Vec::new(), Vec::new());
    each_session(&db, mark.trim_matches('"'), |session, steps| {
        let mut changes: Vec<Hit<PastChange>> = Vec::new();
        let mut named_at = None;
        for step in steps {
            if scope.passes_over(&session, step.at_ms) {
                continue;
            }
            if step.detail.command.as_deref().is_some_and(|command| command.contains(&wanted)) {
                named_at = Some(step.at_ms);
            }
            let changed = step.detail.kind == Some(StepKind::Edit) && step.detail.status == StepStatus::Done;
            let Some(file) = step.detail.file.filter(|_| changed) else { continue };
            let Some((path, elsewhere)) = scope.locate(&session, &file.path) else { continue };
            if path != wanted && !path.ends_with(&end) {
                continue;
            }
            match changes.iter_mut().find(|one| one.what.path == path && one.elsewhere == elsewhere) {
                Some(one) => {
                    one.at_ms = step.at_ms;
                    (one.what.times, one.what.seq) = (one.what.times + 1, step.seq);
                }
                None => {
                    let what = PastChange { path, times: 1, seq: step.seq };
                    changes.push(Hit { session: session.clone(), at_ms: step.at_ms, elsewhere, what });
                }
            }
        }
        let (whole, mut partly): (Vec<_>, Vec<_>) = changes.into_iter().partition(|one| one.what.path == wanted);
        if let Some(at_ms) = named_at
            && scope.holds(&session)
            && whole.iter().all(|one| one.elsewhere.is_some())
        {
            naming.push((session, at_ms));
        }
        exact.extend(whole);
        // The one last changed in a project stands for the others there.
        partly.sort_by_key(|one| Reverse(one.at_ms));
        let mut told = HashSet::new();
        partly.retain(|one| told.insert(one.elsewhere.clone()));
        ending.extend(partly);
    })?;

    let mut found = scope.sift(&db, exact)?;
    if found.sessions.is_empty() {
        let here = ending.iter().filter(|one| one.elsewhere.is_none());
        let changed: HashSet<String> = here.map(|one| one.session.clone()).collect();
        naming.retain(|(session, _)| !changed.contains(session));
        let PastFound { sessions, more, elsewhere } = scope.sift(&db, ending)?;
        (found.sessions, found.more) = (sessions, more);
        if found.elsewhere.is_empty() {
            found.elsewhere = elsewhere;
        }
    }
    naming.sort_by_key(|(_, at_ms)| Reverse(*at_ms));
    let naming_more = naming.len().saturating_sub(NAMING);
    let mut latest = Vec::new();
    for (session, at_ms) in naming.iter().take(NAMING) {
        latest.extend(scope.told_of(&db, session, *at_ms)?);
    }
    Ok(PastChanges { found, naming: latest, naming_more })
}

/// The latest sessions within `reach` where a step failed with every word of `query` in what it ran or
/// what came of it; with no words, where any did.
pub(crate) fn past_failed(path: &Path, query: &str, reach: &Reach) -> Result<PastFound<PastFailure>> {
    let db = reader(path)?;
    let scope = Scope::of(&db, reach)?;
    let words = words_of(query);
    let has_all = |text: &str| has_all(&text.to_lowercase(), &words);
    let mut hits = Vec::new();
    each_session(&db, "\"status\":\"failed\"", |session, steps| {
        let ran = |step: Step| (step.detail.command.unwrap_or(step.text), step.detail.output.unwrap_or_default());
        let mut failed: Vec<_> = steps
            .into_iter()
            .filter(|step| step.detail.status == StepStatus::Failed && !scope.passes_over(&session, step.at_ms))
            .map(|step| (step.seq, step.at_ms, step.detail.exit_code, ran(step)))
            .filter(|(.., (what, output))| has_all(&format!("{what}\n{output}")))
            .collect();
        if !words.is_empty() {
            // A secret is not to be found by guessing at it.
            failed.retain(|(.., (what, output))| has_all(&without_secrets(&format!("{what}\n{output}"))));
        }
        let times = failed.len();
        let Some((seq, at_ms, exit_code, (what, output))) = failed.pop() else { return };
        let excerpt = failing(&without_secrets(&output), &words);
        let what = without_secrets(&what).chars().take(COMMAND).collect();
        let what = PastFailure { seq, times, what, exit_code, excerpt };
        hits.extend(scope.hit(session, at_ms, what));
    })?;
    scope.sift(&db, hits)
}

/// The part of what a failed step put out that has the words, or else its end, where most say why.
fn failing(output: &str, words: &[String]) -> String {
    if !words.is_empty()
        && let Some(found) = excerpt(output, words, EXCERPT)
    {
        return found;
    }
    let output = output.trim();
    let most = EXCERPT.before + EXCERPT.after;
    let skipped = output.chars().count().saturating_sub(most);
    let end: String = output.chars().skip(skipped).collect();
    if skipped > 0 { format!("\u{2026}{end}") } else { end }
}
