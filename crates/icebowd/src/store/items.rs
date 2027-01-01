//! What was said and done in each session, one item after the other. All but the steps agents take is
//! little, and is read by its kind, without going through them.

use anyhow::Result;
use icebow_proto::{Item, Seq, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};

use super::{
    now_ms,
    searched::{self, Spot},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Timed {
    pub seq: Seq,
    pub at: u64,
    pub item: Item,
}

impl Timed {
    pub(crate) fn frame(self, session: SessionId) -> icebow_proto::Frame {
        icebow_proto::Frame::Item { session, seq: self.seq, at: self.at, item: self.item }
    }
}

/// A kind of item that is asked for by itself, known by the first letters it is kept with, as each has
/// its kind first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::store) enum Kind {
    Said,
    Message,
    Note,
    Rewound,
    Point,
    /// Those compacted, and the reviews of what is complete.
    Compacted,
    Picture,
    PluginCard,
}

impl Kind {
    fn letters(self) -> &'static str {
        match self {
            Self::Said => r#"{"item":"sai"#,
            Self::Message => r#"{"item":"mes"#,
            Self::Note => r#"{"item":"not"#,
            Self::Rewound => r#"{"item":"rew"#,
            Self::Point => r#"{"item":"poi"#,
            Self::Compacted => r#"{"item":"com"#,
            Self::Picture => r#"{"item":"pic"#,
            Self::PluginCard => r#"{"item":"plu"#,
        }
    }
}

/// Whether `item` is part of what is shown, rather than of what Icebow knows about it.
fn in_conversation(item: &Item) -> bool {
    !matches!(item, Item::Rewound { .. } | Item::Point { .. } | Item::Withdrawn { .. })
}

pub(in crate::store) fn as_it_stands(items: Vec<Timed>) -> Vec<Timed> {
    let mut kept: Vec<Timed> = Vec::new();
    for timed in items {
        match timed.item {
            Item::Rewound { to } => kept.retain(|earlier| earlier.seq.0 < to),
            _ if in_conversation(&timed.item) => kept.push(timed),
            _ => {}
        }
    }
    kept
}

/// Puts `item` at a place of the session with the row `id`, as of now.
pub(in crate::store) fn put(tx: &Transaction<'_>, id: i64, place: Seq, item: &Item) -> Result<Timed> {
    let at = now_ms() as u64;
    put_at(tx, id, place, at, item)?;
    Ok(Timed { seq: place, at, item: item.clone() })
}

/// Puts `item` at a place of the session with the row `id`, as of the time `at`.
pub(in crate::store) fn put_at(tx: &Transaction<'_>, id: i64, place: Seq, at: u64, item: &Item) -> Result<()> {
    let body = serde_json::to_string(item)?;
    tx.prepare_cached("INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)")?.execute(params![
        id,
        place.0 as i64,
        body,
        at as i64
    ])?;
    searched::keep(tx, Spot { session: id, seq: place.0 }, at, item, &body)
}

/// The place of an item, or the number of a shell event, which a row begins with.
pub(in crate::store) fn seq(row: &rusqlite::Row<'_>) -> rusqlite::Result<Seq> {
    row.get::<_, i64>(0).map(|place| Seq(place as u64))
}

pub(in crate::store) fn timed(row: &rusqlite::Row<'_>) -> rusqlite::Result<Timed> {
    let item = serde_json::from_str(row.get_ref(2)?.as_str()?).unwrap_or(Item::Unknown);
    Ok(Timed { seq: seq(row)?, at: row.get::<_, i64>(1)? as u64, item })
}

/// The items of a session after one place and before another, as far as there are such.
pub(in crate::store) fn between(
    db: &Connection,
    id: i64,
    after: Option<Seq>,
    before: Option<Seq>,
) -> Result<Vec<Timed>> {
    let mut between = db.prepare_cached(
        "SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND seq > ?2 AND seq < ?3 ORDER BY seq",
    )?;
    let (after, before) = (after.map_or(0, |seq| seq.0 as i64), before.map_or(i64::MAX, |seq| seq.0 as i64));
    let rows = between.query_map([id, after, before], timed)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(in crate::store) fn at(db: &Connection, spot: Spot) -> Result<Option<Timed>> {
    let mut at = db.prepare_cached("SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND seq = ?2")?;
    Ok(at.query_row(params![spot.session, spot.seq as i64], timed).optional()?)
}

/// When the item at `spot` was put there.
pub(in crate::store) fn when(db: &Connection, spot: Spot) -> Result<Option<u64>> {
    let mut at = db.prepare_cached("SELECT at_ms FROM items WHERE session_id = ?1 AND seq = ?2")?;
    let at = at.query_row(params![spot.session, spot.seq as i64], |row| row.get::<_, i64>(0)).optional()?;
    Ok(at.map(|at| at.try_into().unwrap_or(0)))
}

/// The items of `kinds` in a session, in their order.
pub(in crate::store) fn of_kinds(db: &Connection, id: i64, kinds: &[Kind]) -> Result<Vec<Timed>> {
    let mut of = db.prepare_cached(
        "SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND substr(body, 1, 12) = ?2 ORDER BY seq",
    )?;
    let mut all = Vec::new();
    for kind in kinds {
        for row in of.query_map(params![id, kind.letters()], timed)? {
            all.push(row?);
        }
    }
    all.sort_by_key(|timed: &Timed| timed.seq.0);
    Ok(all)
}

/// What `found` makes of the latest item of `kind` in a session that it makes anything of.
pub(in crate::store) fn latest<T>(
    db: &Connection,
    id: i64,
    kind: Kind,
    mut found: impl FnMut(Timed) -> Option<T>,
) -> Result<Option<T>> {
    let mut of = db.prepare_cached(
        "SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND substr(body, 1, 12) = ?2 ORDER BY seq DESC",
    )?;
    let mut rows = of.query(params![id, kind.letters()])?;
    while let Some(row) = rows.next()? {
        if let Some(found) = found(timed(row)?) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// What was taken back in a session: from which place, and up to where that was done.
pub(in crate::store) struct TakenBack(Vec<(u64, u64)>);

impl TakenBack {
    pub(in crate::store) fn of(db: &Connection, id: i64) -> Result<Self> {
        let back = of_kinds(db, id, &[Kind::Rewound])?.into_iter().filter_map(|timed| match timed.item {
            Item::Rewound { to } => Some((to, timed.seq.0)),
            _ => None,
        });
        Ok(Self(back.collect()))
    }

    /// Whether `timed` is still in the conversation, if it ever was.
    pub(in crate::store) fn leaves(&self, timed: &Timed) -> bool {
        in_conversation(&timed.item) && !self.0.iter().any(|(to, by)| (*to..*by).contains(&timed.seq.0))
    }
}

/// The item at the place `seq` of a session, if it is still in the conversation.
pub(in crate::store) fn standing(db: &Connection, id: i64, seq: u64) -> Result<Option<Item>> {
    let Some(timed) = at(db, Spot { session: id, seq })? else { return Ok(None) };
    Ok(TakenBack::of(db, id)?.leaves(&timed).then_some(timed.item))
}

/// The steps of a session that read a file.
pub(in crate::store) fn reading(db: &Connection, id: i64) -> Result<Vec<Timed>> {
    let mut of = db.prepare_cached(
        "SELECT seq, at_ms, body FROM items
         WHERE session_id = ?1 AND substr(body, 1, 12) = '{\"item\":\"ste' AND instr(body, '\"kind\":\"read\"') > 0
         ORDER BY seq",
    )?;
    let rows = of.query_map([id], timed)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Has the items of `session` be found as they are now kept, after they were put in all at once.
pub(in crate::store) fn find_again(tx: &Transaction<'_>, session: i64) -> Result<()> {
    searched::forget(tx, session)?;
    keep_all(tx, Some(session))
}

/// Has all items be found, unless they are by what was kept as each was put in: from the start, or
/// since all were gone through here.
pub(in crate::store) fn fill(tx: &Transaction<'_>) -> Result<()> {
    if searched::has_all(tx)? {
        return Ok(());
    }
    searched::forget_all(tx)?;
    keep_all(tx, None)?;
    searched::now_has_all(tx)
}

fn keep_all(tx: &Transaction<'_>, session: Option<i64>) -> Result<()> {
    let of = if session.is_some() { "session_id = ?1 AND" } else { "" };
    let mut all = tx.prepare(&format!(
        "SELECT seq, at_ms, body, session_id FROM items
         WHERE {of} substr(body, 1, 12) IN ('{{\"item\":\"mes', '{{\"item\":\"sai', '{{\"item\":\"rew', '{{\"item\":\"ste')
         ORDER BY session_id, seq"
    ))?;
    let mut rows = all.query(params_from_iter(session))?;
    while let Some(row) = rows.next()? {
        let (one, session) = (timed(row)?, row.get(3)?);
        searched::keep(tx, Spot { session, seq: one.seq.0 }, one.at, &one.item, row.get_ref(2)?.as_str()?)?;
    }
    Ok(())
}

/// Fails unless just that can be found which would be, were all that is kept put in anew.
#[cfg(test)]
pub(in crate::store) fn assert_in_step(db: &mut Connection) {
    fn found(db: &Connection) -> Vec<Vec<String>> {
        [
            "SELECT rowid, text FROM messages_fts ORDER BY rowid",
            "SELECT rowid FROM messages_fts WHERE messages_fts MATCH '\"tid\"' ORDER BY rowid",
            "SELECT place, name FROM step_edits ORDER BY place",
            "SELECT rowid FROM step_commands_fts ORDER BY rowid",
            "SELECT rowid FROM step_commands_fts WHERE step_commands_fts MATCH '\"tid\"' ORDER BY rowid",
            "SELECT place, at_ms, call, itself FROM step_failures ORDER BY place",
            "SELECT rowid FROM step_failures_fts ORDER BY rowid",
            "SELECT rowid FROM step_failures_fts WHERE step_failures_fts MATCH '\"tid\"' ORDER BY rowid",
        ]
        .map(|asked| {
            let mut asked = db.prepare(asked).unwrap();
            let columns = asked.column_count();
            let row = |row: &rusqlite::Row<'_>| {
                Ok((0..columns).map(|at| format!("{:?} ", row.get_ref(at).unwrap())).collect::<String>())
            };
            asked.query_map([], row).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
        })
        .into()
    }
    let now = found(db);
    let tx = db.transaction().unwrap();
    searched::forget_all(&tx).unwrap();
    keep_all(&tx, None).unwrap();
    assert_eq!(now, found(&tx));
}
