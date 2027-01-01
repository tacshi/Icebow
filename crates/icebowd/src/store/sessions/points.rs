//! The places in a conversation that its agent can go back to or fork from, and doing so.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use icebow_proto::{Event, HandedFile, Item, Point, Seq, SessionId};
use rusqlite::{OptionalExtension, Transaction, params};

use super::timeline::initial_attachments;
use crate::{
    attached,
    store::{
        Store,
        database::immediate_tx,
        items::{Kind, Timed, as_it_stands, latest, of_kinds, put_at, standing},
        lookup_row, now_ms, row_in,
        summaries::{changed, new_session_id},
    },
};

impl Store {
    pub(crate) fn point(&self, session: &SessionId, of: u64) -> Result<Option<Point>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        if standing(&self.db, id, of)?.is_none() {
            return Ok(None);
        }
        latest(&self.db, id, Kind::Point, |timed| match timed.item {
            Item::Point { of: at, point } if at == of => Some(point),
            _ => None,
        })
    }

    pub(crate) fn mark_point(&mut self, session: &SessionId, of: u64, point: &Point) -> Result<Option<(Timed, Event)>> {
        let marked = self.mark_points(session, &[(of, point.clone())])?;
        Ok(marked.and_then(|(mut marked, event)| Some((marked.pop()?, event))))
    }

    /// Keeps the `points` its agent can go back to or fork from, each with the message it is before. Those
    /// that were known already are left out; nothing is told where all were.
    pub(crate) fn mark_points(
        &mut self,
        session: &SessionId,
        points: &[(u64, Point)],
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let id = self.row(session)?;
        let mut known = HashMap::new();
        for timed in of_kinds(&self.db, id, &[Kind::Point])? {
            if let Item::Point { of, point } = timed.item {
                known.insert(of, point.cursor);
            }
        }
        let mut fresh = Vec::new();
        for (of, point) in points {
            if known.get(of) != Some(&point.cursor) || standing(&self.db, id, *of)?.is_none() {
                known.insert(*of, point.cursor.clone());
                fresh.push(Item::Point { of: *of, point: point.clone() });
            }
        }
        if fresh.is_empty() {
            return Ok(None);
        }
        let tx = immediate_tx(&mut self.db)?;
        let marked = fresh.iter().map(|item| Self::put_last(&tx, id, item)).collect::<Result<_>>()?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((marked, event)))
    }

    pub(crate) fn rewind(&mut self, session: &SessionId, to: u64) -> Result<(Timed, Event)> {
        let known = self.lookup_row(session)?;
        let said = known.map(|id| standing(&self.db, id, to)).transpose()?.flatten();
        let (Some(id), Some(Item::Said { .. })) = (known, said) else {
            bail!("That message is no longer in the conversation.")
        };
        let history = of_kinds(&self.db, id, &[Kind::Said, Kind::Rewound])?;
        let mut surviving_attached = initial_attachments(Self::json_column(&self.db, id, "attached")?, &history);
        for timed in as_it_stands(history) {
            if timed.seq.0 < to
                && let Item::Said { files, .. } = timed.item
            {
                surviving_attached.extend(files);
            }
        }
        let attached_json = serde_json::to_string(&surviving_attached)?;
        let tx = immediate_tx(&mut self.db)?;
        tx.execute("UPDATE sessions SET attached = ?2, recovery = NULL WHERE id = ?1", params![id, attached_json])?;
        tx.execute("DELETE FROM session_steers WHERE session_id = ?1 AND seq >= ?2", params![id, to as i64])?;
        Self::forget_told_from(&tx, id, to)?;
        let added = Self::add(&tx, id, &Item::Rewound { to })?;
        tx.commit()?;
        Ok(added)
    }

    pub(crate) fn fork(
        &mut self,
        from: &SessionId,
        before: Option<u64>,
        agent_session: &str,
        says: &str,
    ) -> Result<Event> {
        let (kept, attachments, pictures, turns) = self.prepare_fork_state(from, before)?;
        let Some(source) = self.lookup_row(from)? else { bail!("That session is no longer on this host.") };
        let tx = immediate_tx(&mut self.db)?;
        let id = Self::insert_forked_session(&tx, source, says, turns, agent_session, &kept, &attachments, &pictures)?;
        Self::copy_told(&tx, source, id, &kept, before)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    fn prepare_fork_state(&self, from: &SessionId, before: Option<u64>) -> Result<ForkState> {
        let history = self.items_after(from, None)?;
        let mut attachments = self.attached(from)?;
        if before.is_some() {
            attachments.retain(|file| file.place.is_empty());
        }
        let mut attachments = initial_attachments(attachments, &history);
        let mut kept = as_it_stands(history);
        kept.retain(|timed| before.is_none_or(|before| timed.seq.0 < before));
        let mut pictures = Vec::new();
        for timed in &mut kept {
            if let Item::Said { files, delivery, .. } = &mut timed.item {
                *delivery = None;
                attachments.extend(files.iter().cloned());
            }
            let owner_of = |file: &HandedFile| self.picture_owner(from, &file.at, &file.name);
            for (owner, name) in attached::inherited(&mut timed.item, from, owner_of)? {
                pictures.push((row_in(&self.db, &owner)?, name));
            }
        }
        let turns = kept.iter().filter_map(|timed| match timed.item {
            Item::Message { turn, .. } => Some(turn),
            _ => None,
        });
        let turns = turns.max().unwrap_or(1);
        Ok((kept, attachments, pictures, turns))
    }

    pub(crate) fn picture_owner(&self, session: &SessionId, at: &str, name: &str) -> Result<Option<SessionId>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let Some(raw_owner) = at.strip_prefix("shown-") else { return Ok(None) };
        let owner_session = SessionId(raw_owner.to_owned());
        if !owner_session.is_valid() {
            return Ok(None);
        }
        let Some(owner) = lookup_row(&self.db, &owner_session)? else { return Ok(None) };
        let kept: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM inherited_pictures WHERE session_id = ?1 AND owner = ?2 AND name = ?3)",
            params![id, owner, name],
            |r| r.get(0),
        )?;
        Ok(kept.then_some(owner_session))
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_forked_session(
        tx: &Transaction<'_>,
        source: i64,
        says: &str,
        turns: u64,
        agent_session: &str,
        kept: &[Timed],
        attachments: &[HandedFile],
        pictures: &[(i64, String)],
    ) -> Result<i64> {
        let now = now_ms();
        let public_id = new_session_id(tx)?;
        let (raw_title, raw_asked): (String, Option<String>) = tx
            .query_row("SELECT title, asked FROM sessions WHERE id = ?1", [source], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .context("That session is no longer on this host.")?;
        // A user-forked session is an independent local session, not a live bot-bridge thread; strip
        // any leading `[Plugin `<id>`]` wire prefix from its title and opening `asked` metadata so it
        // does not inherit the parent's plugin origin or fold into the bot's sidebar thread.
        let fork_title = icebow_proto::clean_message_text(&raw_title).to_owned();
        let fork_asked = icebow_proto::clean_message_text(raw_asked.as_deref().unwrap_or(&raw_title)).to_owned();
        let made = tx.execute(
            "INSERT INTO sessions (public_id, title, asked, state, says, updated_ms, turns, agent, agents, since_ms, agent_choice, hops,
                 created_ms, agent_session, forks, items, attached, title_settled)
             SELECT ?8, ?9, ?10, 'done', ?2, ?3, ?4, agent, agents, ?3, agent_choice, 0, ?3, ?5, forks, ?6, ?7, 1
             FROM sessions WHERE id = ?1",
            params![
                source,
                says,
                now,
                turns as i64,
                agent_session,
                kept.len() as i64,
                serde_json::to_string(attachments)?,
                public_id.0,
                fork_title,
                fork_asked,
            ],
        )?;
        if made == 0 {
            bail!("That session is no longer on this host.")
        }
        let id = tx.last_insert_rowid();
        Self::copy_forked_relations(tx, source, id, kept, pictures)?;
        Ok(id)
    }

    fn copy_forked_relations(
        tx: &Transaction<'_>,
        source: i64,
        id: i64,
        kept: &[Timed],
        pictures: &[(i64, String)],
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO session_projects (session_id, position, name, path, origin, branch, made)
             SELECT ?2, position, name, path, origin, branch, made FROM session_projects WHERE session_id = ?1",
            params![source, id],
        )?;
        for (owner, name) in pictures {
            tx.execute(
                "INSERT OR IGNORE INTO inherited_pictures (session_id, owner, name) VALUES (?1, ?2, ?3)",
                params![id, owner, name],
            )?;
        }
        for (place, timed) in kept.iter().enumerate() {
            put_at(tx, id, Seq(place as u64 + 1), timed.at, &timed.item)?;
        }
        Ok(())
    }
}

type ForkState = (Vec<Timed>, Vec<HandedFile>, Vec<(i64, String)>, u64);
