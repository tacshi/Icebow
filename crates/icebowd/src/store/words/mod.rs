//! Finding words in what was said in every session, by the person and by their agents.

mod past;

use std::{collections::HashSet, path::Path};

use anyhow::Result;
use icebow_proto::{Item, Seq, SessionId, SessionMatch};
use rusqlite::{Connection, OpenFlags};

use super::Timed;

pub(crate) use past::{PastFound, PastRead, PastSaid, PastSession, Reach, past_found, past_read};

/// How many sessions a search names, the latest first.
const SESSIONS: usize = 60;
/// How much of a message is shown around what was found in it, in characters before and after.
const LINE: Around = Around { before: 32, after: 96 };

/// How much of a message is shown before and after what was found in it, in characters.
#[derive(Clone, Copy)]
struct Around {
    pub before: usize,
    pub after: usize,
}

/// A connection that only reads the database at `path`, apart from the store's own.
fn reader(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.pragma_update(None, "busy_timeout", 5000)?;
    Ok(db)
}

/// The sessions kept in the database at `path` where every word of `query` was said in one message,
/// each with the latest such message. It reads on its own, so that a long history holds nothing up.
pub(crate) fn said_in(path: &Path, query: &str) -> Result<Vec<SessionMatch>> {
    let mut found = every_match(&reader(path)?, query, LINE, false)?;
    found.truncate(SESSIONS);
    Ok(found)
}

/// Every session `query` is found in, the latest first, as `said_in` finds them. With `titled`, also
/// those only their title tells, which the app's own list finds by itself.
fn every_match(db: &Connection, query: &str, around: Around, titled: bool) -> Result<Vec<SessionMatch>> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Ok(Vec::new());
    }
    // Its condition is that of the index `said_items`, so what agents did, most of what is kept, is
    // not read. Side sessions are not listed on their own, and would only use up the places.
    let mut said = db.prepare(
        "SELECT i.seq, i.at_ms, i.body, COALESCE(s.public_id, 'w' || s.id)
         FROM items i INDEXED BY said_items JOIN sessions s ON s.id = i.session_id
         WHERE substr(i.body, 1, 12) IN ('{\"item\":\"mes', '{\"item\":\"sai', '{\"item\":\"rew') AND s.archived = 0
           AND s.role_meta IS NULL
         ORDER BY i.session_id, i.seq",
    )?;
    let mut rows = said.query([])?;
    let mut found: Vec<SessionMatch> = Vec::new();
    while let Some(row) = rows.next()? {
        let session: String = row.get(3)?;
        let Timed { seq, at, item } = super::sessions::parse_timed_item_row(row)?;
        let (text, by_person) = match item {
            Item::Message { text, .. } => (text, false),
            Item::Said { text, from, .. } => (text, from.is_none()),
            Item::Rewound { to } => {
                // What was taken back is no longer there to be found.
                while found.last().is_some_and(|latest| latest.session.0 == session && latest.seq.0 >= to) {
                    found.pop();
                }
                continue;
            }
            _ => continue,
        };
        let Some(excerpt) = excerpt(&text, &words, around) else { continue };
        found.push(SessionMatch { session: SessionId(session), seq, at_ms: at, by_person, excerpt });
    }
    found.reverse();
    found.dedup_by(|earlier, later| earlier.session == later.session);
    begun_with(db, &words, around, titled, &mut found)?;
    found.sort_by_key(|one| std::cmp::Reverse(one.at_ms));
    Ok(found)
}

/// Adds to `found` the sessions that began with every one of `words`, which their items do not tell:
/// what a session was asked first is kept with the session itself. Where that is still its title too, the
/// title tells it, and is looked in only if `titled`.
fn begun_with(
    db: &Connection,
    words: &[String],
    around: Around,
    titled: bool,
    found: &mut Vec<SessionMatch>,
) -> Result<()> {
    let already: HashSet<String> = found.iter().map(|one| one.session.0.clone()).collect();
    let mut asked = db.prepare(
        "SELECT COALESCE(public_id, 'w' || id), created_ms, COALESCE(asked, title), asked_by IS NULL, title
         FROM sessions WHERE (?1 OR asked != title) AND archived = 0 AND role_meta IS NULL",
    )?;
    let mut rows = asked.query([titled])?;
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        if already.contains(&session) {
            continue;
        }
        let mut shown = excerpt(&row.get::<_, String>(2)?, words, around);
        if shown.is_none() && titled {
            shown = excerpt(&row.get::<_, String>(4)?, words, around);
        }
        let Some(excerpt) = shown else { continue };
        let at_ms = row.get::<_, i64>(1)?.try_into().unwrap_or(0);
        found.push(SessionMatch { session: SessionId(session), seq: Seq(0), at_ms, by_person: row.get(3)?, excerpt });
    }
    Ok(())
}

/// The part of `text` around the first of `words`, on one line, if it has all of them.
fn excerpt(text: &str, words: &[String], around: Around) -> Option<String> {
    let lower = text.to_lowercase();
    if !words.iter().all(|word| lower.contains(word.as_str())) {
        return None;
    }
    let first = words.iter().filter_map(|word| lower.find(word.as_str())).min()?;
    // Lower case may be longer or shorter, so places are counted in characters: near enough to show.
    let at = lower[..first].chars().count();
    let from = at.saturating_sub(around.before);
    let mut shown: String = text.chars().skip(from).take(around.before + around.after).collect();
    if from > 0 {
        // From the start of a word, where there are spaces between them.
        if let Some((_, rest)) =
            shown.split_once(char::is_whitespace).filter(|(cut, _)| cut.chars().count() < around.before)
        {
            shown = rest.to_owned();
        }
        shown.insert(0, '\u{2026}');
    }
    if text.chars().count() > from + around.before + around.after {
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
        let excerpt = |text: &str, words: &[String]| super::excerpt(text, words, LINE);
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
