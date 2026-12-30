//! Exclusive claims held by working sessions in `claims`: cleared automatically when a turn
//! ends (`claims_end_with_the_turn`), embedded in `SessionSummary`, and emitting a session change
//! whenever acquired or released.

use anyhow::{Result, bail};
use icebow_proto::{Claim, Event, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{Store, changed, now_ms};

const HOLDING: &str = "SELECT COALESCE(sessions.public_id, 'w' || claims.session_id), sessions.title, claims.what, claims.label, claims.why, claims.since_ms
    FROM claims JOIN sessions ON sessions.id = claims.session_id";

/// A claim and the session holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holding {
    pub session: SessionId,
    pub title: String,
    pub claim: Claim,
}

/// What asking for a claim came to.
#[derive(Debug)]
pub(crate) enum Claimed {
    /// It is the session's now, and its summary says so.
    Taken(Event),
    /// The session held it already.
    Kept(Holding),
    /// Another session holds it.
    By(Holding),
}

impl Store {
    pub(crate) fn claim(&mut self, session: &SessionId, what: &str, label: Option<&str>, why: &str) -> Result<Claimed> {
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let outcome = acquire_claim_in_tx(&tx, id, session, what, label, why)?;
        if matches!(outcome, Claimed::Taken(_)) {
            tx.commit()?;
        }
        Ok(outcome)
    }

    pub(crate) fn update_claim_label(&mut self, session: &SessionId, what: &str, label: &str) -> Result<Option<Event>> {
        let label = label.trim();
        if label.is_empty() {
            return Ok(None);
        }
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE claims SET label = ?1 WHERE session_id = ?2 AND name = ?3 AND COALESCE(label, '') != ?1",
            params![label, id, claim_name(what)],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn release(&mut self, session: &SessionId, what: Option<&str>) -> Result<(Vec<Claim>, Option<Event>)> {
        let Some(id) = self.lookup_row(session)? else { return Ok((Vec::new(), None)) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let gone = delete_session_claims(&tx, id, what)?;
        if gone.is_empty() {
            return Ok((gone, None));
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok((gone, Some(event)))
    }

    pub(crate) fn claims(&self) -> Result<Vec<Holding>> {
        query_all_claims(&self.db)
    }
}

/// A claim's name as claims are compared: two sessions asking for "iOS Simulator" and "ios  simulator"
/// ask for the same thing.
fn claim_name(what: &str) -> String {
    what.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn holding(row: &rusqlite::Row<'_>) -> rusqlite::Result<Holding> {
    Ok(Holding {
        session: SessionId(row.get(0)?),
        title: row.get(1)?,
        claim: Claim {
            what: row.get(2)?,
            label: row.get(3)?,
            why: row.get(4)?,
            since_ms: row.get::<_, i64>(5)? as u64,
        },
    })
}

fn acquire_claim_in_tx(
    tx: &Transaction<'_>,
    id: i64,
    session: &SessionId,
    what: &str,
    label: Option<&str>,
    why: &str,
) -> Result<Claimed> {
    let name = claim_name(what);
    let held = tx.query_row(&format!("{HOLDING} WHERE claims.name = ?1"), [&name], holding).optional()?;
    match held {
        Some(held) if held.session == *session => return Ok(Claimed::Kept(held)),
        Some(held) => return Ok(Claimed::By(held)),
        None => {}
    }
    let working = tx
        .query_row("SELECT state IN ('running', 'waiting') FROM sessions WHERE id = ?1", [id], |row| row.get(0))
        .optional()?
        .unwrap_or(false);
    if !working {
        bail!("Only a session that is working holds a claim, and this one is not.")
    }
    let label = label.map(str::trim).filter(|label| !label.is_empty());
    tx.execute(
        "INSERT INTO claims (name, session_id, what, label, why, since_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![name, id, what.split_whitespace().collect::<Vec<_>>().join(" "), label, why.trim(), now_ms()],
    )?;
    Ok(Claimed::Taken(changed(tx, id)?))
}

fn delete_session_claims(tx: &Transaction<'_>, id: i64, what: Option<&str>) -> Result<Vec<Claim>> {
    Ok(tx
        .prepare(
            "DELETE FROM claims WHERE session_id = ?1 AND (?2 IS NULL OR name = ?2)
             RETURNING what, label, why, since_ms",
        )?
        .query_map(params![id, what.map(claim_name)], |row| {
            Ok(Claim {
                what: row.get(0)?,
                label: row.get(1)?,
                why: row.get(2)?,
                since_ms: row.get::<_, i64>(3)? as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<Claim>>>()?)
}

fn query_all_claims(db: &Connection) -> Result<Vec<Holding>> {
    let mut all = db.prepare(&format!("{HOLDING} ORDER BY claims.since_ms, claims.name"))?;
    Ok(all.query_map([], holding)?.collect::<rusqlite::Result<Vec<_>>>()?)
}
