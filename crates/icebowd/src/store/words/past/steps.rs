//! What agents did in earlier sessions: which of them changed a file, and which hit a failure.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::Path,
};

use anyhow::{Context, Result};
use icebow_proto::{Item, StepDetail, StepKind, StepStatus};
use rusqlite::Connection;

use super::{
    EXCERPT, PastFound, PastSession, Reach,
    scope::{Hit, Scope},
};
use crate::{
    machine::vault::hiding::without_secrets,
    store::{
        database::reader,
        items::at,
        searched::{Failure, Spot, changing, failing, naming, what_failed},
        words::{excerpt, has_all, listed_on_its_own, words_of},
    },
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

/// The step that was kept at `spot`.
fn step_at(db: &Connection, spot: Spot) -> Result<Option<Step>> {
    Ok(at(db, spot)?.and_then(|timed| match timed.item {
        Item::Step { text, detail: Some(detail), .. } => Some(Step { seq: timed.seq.0, at_ms: timed.at, text, detail }),
        _ => None,
    }))
}

/// The steps at `spots`, all in one session: each step once, as the last of them has it.
fn steps_at(db: &Connection, spots: &[Spot]) -> Result<Vec<Step>> {
    let mut steps: Vec<Step> = Vec::new();
    let mut of_call = HashMap::new();
    for spot in spots {
        let Some(step) = step_at(db, *spot)? else { continue };
        let nth = match step.detail.id.as_str() {
            "" => steps.len(),
            call => *of_call.entry(call.to_owned()).or_insert(steps.len()),
        };
        if nth < steps.len() { steps[nth] = step } else { steps.push(step) }
    }
    Ok(steps)
}

/// The latest sessions within `reach` that changed `file`, given by its path in the repository or in
/// full. Where none did, files are found that the path is the end of.
pub(crate) fn past_changed(path: &Path, file: &str, reach: &Reach) -> Result<PastChanges> {
    let db = reader(path)?;
    let scope = Scope::of(&db, reach)?;
    let wanted = scope.wanted(file).with_context(|| {
        format!("`{file}` is no file in a folder of that project. Give its path in the repository.")
    })?;
    let end = format!("/{wanted}");
    let mut spots = changing(&db, wanted.rsplit('/').next().unwrap_or_default())?;
    spots.extend(naming(&db, &wanted)?);
    spots.sort_unstable();
    spots.dedup();

    let (mut exact, mut ending, mut naming) = (Vec::new(), Vec::new(), Vec::new());
    for spots in spots.chunk_by(|one, next| one.session == next.session) {
        let Some(session) = listed_on_its_own(&db, spots[0].session)? else { continue };
        let mut changes: Vec<Hit<PastChange>> = Vec::new();
        let mut named_at = None;
        for step in steps_at(&db, spots)? {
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
    }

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
    let failures = failing(&db, &words)?;
    let mut hits = Vec::new();
    for failures in failures.chunk_by(|one, next| one.spot.session == next.spot.session) {
        let Some(session) = listed_on_its_own(&db, failures[0].spot.session)? else { continue };
        let mut failures: Vec<&Failure> =
            failures.iter().filter(|one| !scope.passes_over(&session, one.at_ms)).collect();
        // The last one tells when it was. How many have the words is only counted where that is told.
        while let Some(last) = failures.last() {
            if has_words(&db, last.spot, &words)? {
                hits.extend(scope.hit(session, last.at_ms, failures));
                break;
            }
            failures.pop();
        }
    }
    let PastFound { sessions, more, elsewhere } = scope.sift(&db, hits)?;
    let mut told = Vec::new();
    for (session, failures) in sessions {
        let Some((last, before)) = failures.split_last() else { continue };
        let Some(Step { seq, text, detail, .. }) = step_at(&db, last.spot)? else { continue };
        let mut times = 1;
        for one in before {
            times += usize::from(has_words(&db, one.spot, &words)?);
        }
        let what = without_secrets(detail.command.as_ref().unwrap_or(&text)).chars().take(COMMAND).collect();
        let excerpt = shown(&without_secrets(detail.output.as_deref().unwrap_or_default()), &words);
        told.push((session, PastFailure { seq, times, what, exit_code: detail.exit_code, excerpt }));
    }
    Ok(PastFound { sessions: told, more, elsewhere })
}

/// Whether the failed step at `spot` has all of `words` in what it ran or put out, and not only in a
/// secret there: that is not to be found by guessing at it.
fn has_words(db: &Connection, spot: Spot, words: &[String]) -> Result<bool> {
    if words.is_empty() {
        return Ok(true);
    }
    let Some(step) = step_at(db, spot)? else { return Ok(false) };
    let all = what_failed(&step.text, &step.detail);
    Ok(has_all(&all.to_lowercase(), words) && has_all(&without_secrets(&all).to_lowercase(), words))
}

/// The part of what a failed step put out that has the words, or else its end, where most say why.
fn shown(output: &str, words: &[String]) -> String {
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
