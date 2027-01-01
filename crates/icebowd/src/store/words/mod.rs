//! Finding words in what was said in every session, by the person and by their agents.

mod past;

use std::{collections::HashSet, path::Path};

use anyhow::Result;
use icebow_proto::{Item, Seq, SessionId, SessionMatch};
use rusqlite::{Connection, OptionalExtension};

use super::{
    database::reader,
    items::{at, when},
    searched::{Spot, saying},
};
use crate::machine::vault::hiding::without_secrets;

pub(crate) use past::{
    PastChange, PastChanges, PastFailure, PastFound, PastRead, PastSaid, PastSession, Reach, past_changed, past_failed,
    past_found, past_read,
};

/// How many sessions a search names, the latest first.
const SESSIONS: usize = 60;
/// How the app's own list shows what the person finds.
const LISTED: Manner = Manner { before: 32, after: 96, for_agent: false };

/// How a search shows what it finds.
#[derive(Clone, Copy)]
struct Manner {
    /// How much of a message is shown before and after the words found in it, in characters.
    before: usize,
    after: usize,
    /// An agent asks: sessions only their title tells are found too, which the app's own list finds by
    /// itself, and secrets are neither shown nor found.
    for_agent: bool,
}

impl Manner {
    fn excerpt(self, text: &str, words: &[String]) -> Option<String> {
        let found = excerpt(text, words, self)?;
        if self.for_agent { excerpt(&without_secrets(text), words, self) } else { Some(found) }
    }
}

/// The sessions kept in the database at `path` where every word of `query` was said in one message,
/// each with the latest such message. It reads on its own, so that a long history holds nothing up.
pub(crate) fn said_in(path: &Path, query: &str) -> Result<Vec<SessionMatch>> {
    let db = reader(path)?;
    every_match(&db, query, LISTED, SESSIONS)
}

fn words_of(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// What the session with the row `id` goes by, if it is listed on its own: side sessions are not, and
/// would only use up the places.
fn listed_on_its_own(db: &Connection, id: i64) -> Result<Option<String>> {
    let mut of =
        db.prepare_cached("SELECT public_id FROM sessions WHERE id = ?1 AND archived = 0 AND role_meta IS NULL")?;
    Ok(of.query_row([id], |row| row.get(0)).optional()?)
}

/// The latest message at one of `spots`, all in `session`, that is shown with the words in it.
fn latest(
    db: &Connection,
    session: &str,
    spots: &[Spot],
    words: &[String],
    manner: Manner,
) -> Result<Option<SessionMatch>> {
    for spot in spots.iter().rev() {
        let Some(timed) = at(db, *spot)? else { continue };
        let (text, by_person) = match timed.item {
            Item::Message { text, .. } => (text, false),
            Item::Said { text, from, .. } => (text, from.is_none()),
            _ => continue,
        };
        if let Some(excerpt) = manner.excerpt(icebow_proto::clean_message_text(&text), words) {
            let session = SessionId(session.to_owned());
            return Ok(Some(SessionMatch { session, seq: timed.seq, at_ms: timed.at, by_person, excerpt }));
        }
    }
    Ok(None)
}

fn has_all(lower: &str, words: &[String]) -> bool {
    words.iter().all(|word| lower.contains(word.as_str()))
}

/// The `most` sessions `query` is found in, the latest first, as `said_in` finds them.
fn every_match(db: &Connection, query: &str, manner: Manner, most: usize) -> Result<Vec<SessionMatch>> {
    let words = words_of(query);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let spots = saying(db, &words)?;
    let mut having: Vec<(u64, String, &[Spot])> = Vec::new();
    for spots in spots.chunk_by(|one, next| one.session == next.session) {
        let Some(last) = spots.last() else { continue };
        if let Some(session) = listed_on_its_own(db, last.session)? {
            having.push((when(db, *last)?.unwrap_or(0), session, spots));
        }
    }
    // The latest first, so that no message is read that is not shown.
    having.sort_by_key(|(at_ms, ..)| std::cmp::Reverse(*at_ms));
    let mut found = Vec::new();
    for (_, session, spots) in &having {
        if found.len() == most {
            break;
        }
        found.extend(latest(db, session, spots, &words, manner)?);
    }
    // For an agent, a session whose every message has the words in a secret is not found by those.
    let already = match manner.for_agent {
        true => found.iter().map(|one| one.session.0.clone()).collect(),
        false => having.into_iter().map(|(_, session, _)| session).collect(),
    };
    found.extend(begun_with(db, &words, manner, &already)?);
    found.sort_by_key(|one| std::cmp::Reverse(one.at_ms));
    found.truncate(most);
    Ok(found)
}

/// The sessions that began with every one of `words`, but those found `already`. Their items do not tell:
/// what a session was asked first is kept with the session itself. Where that is still its title too, the
/// title tells it.
fn begun_with(
    db: &Connection,
    words: &[String],
    manner: Manner,
    already: &HashSet<String>,
) -> Result<Vec<SessionMatch>> {
    let mut found = Vec::new();
    let mut asked = db.prepare_cached(
        "SELECT public_id, created_ms, COALESCE(asked, title),
                asked_by IS NULL AND started_by IS NULL, title
         FROM sessions WHERE (?1 OR asked != title) AND archived = 0 AND role_meta IS NULL",
    )?;
    let mut rows = asked.query([manner.for_agent])?;
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        if already.contains(&session) {
            continue;
        }
        let asked_raw: String = row.get(2)?;
        let asked = icebow_proto::clean_message_text(&asked_raw);
        let mut shown = manner.excerpt(asked, words);
        if shown.is_none()
            && manner.for_agent
            && manner.excerpt(icebow_proto::clean_message_text(&row.get::<_, String>(4)?), words).is_some()
        {
            // The title is told anyway, and nobody said it: what was asked is what stands at that place.
            shown = manner.excerpt(asked, &[]);
        }
        let Some(excerpt) = shown else { continue };
        let at_ms = row.get::<_, i64>(1)?.try_into().unwrap_or(0);
        found.push(SessionMatch { session: SessionId(session), seq: Seq(0), at_ms, by_person: row.get(3)?, excerpt });
    }
    Ok(found)
}

/// The part of `text` around the first of `words`, on one line, if it has all of them; its beginning
/// where there are none.
fn excerpt(text: &str, words: &[String], manner: Manner) -> Option<String> {
    let lower = text.to_lowercase();
    if !has_all(&lower, words) {
        return None;
    }
    let first = words.iter().filter_map(|word| lower.find(word.as_str())).min().unwrap_or(0);
    // Lower case may be longer or shorter, so places are counted in characters: near enough to show.
    let at = lower[..first].chars().count();
    let from = at.saturating_sub(manner.before);
    let mut shown: String = text.chars().skip(from).take(manner.before + manner.after).collect();
    if from > 0 {
        // From the start of a word, where there are spaces between them.
        if let Some((_, rest)) =
            shown.split_once(char::is_whitespace).filter(|(cut, _)| cut.chars().count() < manner.before)
        {
            shown = rest.to_owned();
        }
        shown.insert(0, '\u{2026}');
    }
    if text.chars().count() > from + manner.before + manner.after {
        shown.push('\u{2026}');
    }
    // As it reads, without the marks for bold and code.
    let read = shown.replace("**", "").replace('`', "");
    Some(read.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_excerpt_is_a_line_around_the_first_word_and_needs_them_all() {
        let excerpt = |text: &str, words: &[String]| super::excerpt(text, words, LISTED);
        let words = |query: &str| query.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(excerpt("Set the Tide\ntable up.", &words("tide up")).unwrap(), "Set the Tide table up.");
        assert_eq!(excerpt("Set the tide table up.", &words("tide down")), None);
        let long = format!("{}needle {}", "hay ".repeat(40), "straw ".repeat(40));
        let shown = excerpt(&long, &words("needle")).unwrap();
        assert!(shown.starts_with("\u{2026}hay ") && shown.contains("needle straw") && shown.ends_with('\u{2026}'));
        assert_eq!(excerpt("**Looked.** At `tides`", &words("looked")).unwrap(), "Looked. At tides");
        assert_eq!(excerpt("潮位表を更新", &words("位表")).unwrap(), "潮位表を更新");
    }
}
