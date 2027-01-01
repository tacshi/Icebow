//! Which sidecars a session has, here or on another computer: what each was last told of it, and the
//! turn whose reply it waits for.

use anyhow::Result;
use icebow_proto::{HostId, SessionId, SidecarContextMode};
use rusqlite::{OptionalExtension, params};

use super::super::Sessions;
use crate::host::shared::Shared;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SidecarBinding {
    pub(super) parent: SessionId,
    pub(super) role: String,
    pub(super) child: SessionId,
    pub(super) parent_seen_seq: u64,
    pub(super) context_mode: SidecarContextMode,
    pub(super) last_diff_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BoundSidecar {
    Local {
        key: String,
        child: SessionId,
    },
    Remote {
        key: String,
        host: HostId,
        computer: String,
        child: SessionId,
        parent_seen_seq: u64,
        context_mode: SidecarContextMode,
        last_diff_hash: String,
    },
}

/// The reply a session waits for: that of `role`, its sidecar `child`, in the turn `report_turn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Awaited {
    pub(super) parent: SessionId,
    pub(super) role: String,
    pub(super) child: SessionId,
    pub(super) report_turn: u64,
}

/// A reply waited for from a sidecar on the paired computer `peer_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemoteReturnWatch {
    pub(super) awaited: Awaited,
    pub(super) handle: String,
    pub(super) peer_id: HostId,
    pub(super) peer_computer: String,
}

impl Sessions {
    pub(super) fn bind_sidecar_child(
        shared: &Shared,
        parent: &SessionId,
        key: &str,
        child: &SessionId,
        context_mode: SidecarContextMode,
        parent_seen_seq: u64,
        last_diff_hash: &str,
    ) -> Result<()> {
        let seen = i64::try_from(parent_seen_seq).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let p = crate::store::row_in(tx, parent)?;
            let c = crate::store::row_in(tx, child)?;
            tx.execute(
                "INSERT INTO session_roles (
                     parent_session_id, role, child_session_id, parent_seen_seq, context_mode,
                     last_diff_hash, remote_host, remote_child_id, remote_computer, report_turn
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', '', '', 0)
                 ON CONFLICT (parent_session_id, role) DO UPDATE SET
                     child_session_id = excluded.child_session_id,
                     parent_seen_seq = excluded.parent_seen_seq,
                     context_mode = excluded.context_mode,
                     last_diff_hash = excluded.last_diff_hash,
                     remote_host = '',
                     remote_child_id = '',
                     remote_computer = '',
                     report_turn = 0",
                params![p, key, c, seen, context_mode.as_str(), last_diff_hash],
            )?;
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind_remote_sidecar_child(
        shared: &Shared,
        parent: &SessionId,
        key: &str,
        remote_host: &HostId,
        remote_child: &SessionId,
        remote_computer: &str,
        context_mode: SidecarContextMode,
        parent_seen_seq: u64,
        last_diff_hash: &str,
    ) -> Result<()> {
        let seen = i64::try_from(parent_seen_seq).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let p = crate::store::row_in(tx, parent)?;
            tx.execute(
                "INSERT INTO session_roles (
                     parent_session_id, role, child_session_id, parent_seen_seq, context_mode,
                     last_diff_hash, remote_host, remote_child_id, remote_computer, report_turn
                 )
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, 0)
                 ON CONFLICT (parent_session_id, role) DO UPDATE SET
                     child_session_id = 0,
                     parent_seen_seq = excluded.parent_seen_seq,
                     context_mode = excluded.context_mode,
                     last_diff_hash = excluded.last_diff_hash,
                     remote_host = excluded.remote_host,
                     remote_child_id = excluded.remote_child_id,
                     remote_computer = excluded.remote_computer,
                     report_turn = 0",
                params![
                    p,
                    key,
                    seen,
                    context_mode.as_str(),
                    last_diff_hash,
                    remote_host.0,
                    remote_child.0,
                    remote_computer
                ],
            )?;
            Ok(())
        })
    }

    pub(super) fn sidecar_binding_by_child(shared: &Shared, child: &SessionId) -> Result<Option<SidecarBinding>> {
        shared.store().read(|db| {
            let Some(c) = crate::store::lookup_row(db, child)? else { return Ok(None) };
            db.query_row(
                "SELECT p.public_id,
                        r.role,
                        c.public_id,
                        r.parent_seen_seq,
                        r.context_mode,
                        r.last_diff_hash
                 FROM session_roles r
                 JOIN sessions p ON p.id = r.parent_session_id
                 JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.child_session_id = ?1 AND r.remote_host = '' LIMIT 1",
                params![c],
                |r| {
                    let parent_id: String = r.get(0)?;
                    let role: String = r.get(1)?;
                    let child_id: String = r.get(2)?;
                    let seen: i64 = r.get(3)?;
                    let mode_str: String = r.get(4)?;
                    let hash: String = r.get(5)?;
                    Ok(SidecarBinding {
                        parent: SessionId(parent_id),
                        role,
                        child: SessionId(child_id),
                        parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                        context_mode: SidecarContextMode::parse(&mode_str).unwrap_or_default(),
                        last_diff_hash: hash,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub(super) fn remote_sidecar_binding_by_child(
        shared: &Shared,
        parent: &SessionId,
        remote_child: &SessionId,
    ) -> Result<Option<SidecarBinding>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(None) };
            db.query_row(
                "SELECT r.role, r.parent_seen_seq, r.context_mode, r.last_diff_hash
                 FROM session_roles r
                 WHERE r.parent_session_id = ?1 AND r.remote_child_id = ?2 AND r.remote_host != ''
                 LIMIT 1",
                params![p, remote_child.0],
                |r| {
                    let role: String = r.get(0)?;
                    let seen: i64 = r.get(1)?;
                    let mode_str: String = r.get(2)?;
                    let hash: String = r.get(3)?;
                    Ok(SidecarBinding {
                        parent: parent.clone(),
                        role,
                        child: remote_child.clone(),
                        parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                        context_mode: SidecarContextMode::parse(&mode_str).unwrap_or_default(),
                        last_diff_hash: hash,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub(super) fn update_sidecar_sync(
        shared: &Shared,
        parent: &SessionId,
        role: &str,
        parent_seen_seq: u64,
        context_mode: Option<SidecarContextMode>,
        last_diff_hash: Option<&str>,
    ) -> Result<()> {
        let seen = i64::try_from(parent_seen_seq).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let p = crate::store::row_in(tx, parent)?;
            tx.execute(
                "UPDATE session_roles
                 SET parent_seen_seq = MAX(parent_seen_seq, ?3),
                     context_mode = COALESCE(?4, context_mode),
                     last_diff_hash = COALESCE(?5, last_diff_hash)
                 WHERE parent_session_id = ?1 AND role = ?2",
                params![p, role, seen, context_mode.map(SidecarContextMode::as_str), last_diff_hash],
            )?;
            Ok(())
        })
    }

    pub(super) fn sidecar_child(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<SessionId>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(None) };
            let id: Option<String> = db
                .query_row(
                    "SELECT s.public_id
                     FROM session_roles r
                     JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.role = ?2 AND r.remote_host = ''",
                    params![p, key],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(id.map(SessionId))
        })
    }

    #[cfg(test)]
    pub(super) fn sidecar_children(shared: &Shared, parent: &SessionId) -> Result<Vec<(String, SessionId)>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(Vec::new()) };
            let mut bound = db.prepare(
                "SELECT r.role, s.public_id
                 FROM session_roles r
                 JOIN sessions s ON s.id = r.child_session_id
                 WHERE r.parent_session_id = ?1 AND r.remote_host = ''
                 ORDER BY r.role",
            )?;
            let rows = bound.query_map([p], |r| Ok((r.get::<_, String>(0)?, SessionId(r.get(1)?))))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub(super) fn unbind_local_sidecar_child(
        shared: &Shared,
        parent: &SessionId,
        key: &str,
    ) -> Result<Option<SessionId>> {
        shared.store().write(|tx| {
            let Some(parent_row) = crate::store::lookup_row(tx, parent)? else { return Ok(None) };
            let was: Option<String> = tx
                .query_row(
                    "SELECT s.public_id
                     FROM session_roles r
                     JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.role = ?2 AND r.remote_host = ''",
                    params![parent_row, key],
                    |r| r.get(0),
                )
                .optional()?;
            if was.is_some() {
                tx.execute(
                    "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2 AND remote_host = ''",
                    params![parent_row, key],
                )?;
            }
            Ok(was.map(SessionId))
        })
    }

    pub(super) fn all_bound_sidecars(shared: &Shared, parent: &SessionId) -> Result<Vec<BoundSidecar>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(Vec::new()) };
            let mut stmt = db.prepare(
                "SELECT r.role,
                        COALESCE(s.public_id, ''),
                        r.parent_seen_seq,
                        r.context_mode,
                        r.last_diff_hash,
                        r.remote_host,
                        r.remote_child_id,
                        r.remote_computer
                 FROM session_roles r
                 LEFT JOIN sessions s ON s.id = r.child_session_id
                 WHERE r.parent_session_id = ?1
                 ORDER BY r.role",
            )?;
            let rows = stmt.query_map([p], |r| {
                let key: String = r.get(0)?;
                let local_child: String = r.get(1)?;
                let seen: i64 = r.get(2)?;
                let mode: String = r.get(3)?;
                let hash: String = r.get(4)?;
                let remote_host: String = r.get(5)?;
                let remote_child: String = r.get(6)?;
                let remote_computer: String = r.get(7)?;
                if !remote_host.is_empty() && !remote_child.is_empty() {
                    Ok(BoundSidecar::Remote {
                        key,
                        host: HostId(remote_host),
                        computer: remote_computer,
                        child: SessionId(remote_child),
                        parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                        context_mode: SidecarContextMode::parse(&mode).unwrap_or_default(),
                        last_diff_hash: hash,
                    })
                } else {
                    Ok(BoundSidecar::Local { key, child: SessionId(local_child) })
                }
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub(super) fn unbind_bound_sidecar(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<BoundSidecar>> {
        shared.store().write(|tx| {
            let Some(parent_row) = crate::store::lookup_row(tx, parent)? else { return Ok(None) };
            let found: Option<BoundSidecar> = tx
                .query_row(
                    "SELECT r.role,
                            COALESCE(s.public_id, ''),
                            r.parent_seen_seq,
                            r.context_mode,
                            r.last_diff_hash,
                            r.remote_host,
                            r.remote_child_id,
                            r.remote_computer
                     FROM session_roles r
                     LEFT JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.role = ?2",
                    params![parent_row, key],
                    |r| {
                        let role: String = r.get(0)?;
                        let local_child: String = r.get(1)?;
                        let seen: i64 = r.get(2)?;
                        let mode: String = r.get(3)?;
                        let hash: String = r.get(4)?;
                        let remote_host: String = r.get(5)?;
                        let remote_child: String = r.get(6)?;
                        let remote_computer: String = r.get(7)?;
                        if !remote_host.is_empty() && !remote_child.is_empty() {
                            Ok(BoundSidecar::Remote {
                                key: role,
                                host: HostId(remote_host),
                                computer: remote_computer,
                                child: SessionId(remote_child),
                                parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                                context_mode: SidecarContextMode::parse(&mode).unwrap_or_default(),
                                last_diff_hash: hash,
                            })
                        } else {
                            Ok(BoundSidecar::Local { key: role, child: SessionId(local_child) })
                        }
                    },
                )
                .optional()?;
            if found.is_some() {
                tx.execute(
                    "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                    params![parent_row, key],
                )?;
            }
            Ok(found)
        })
    }

    /// Waits for the reply `awaited`, in place of any other of that sidecar.
    pub(super) fn await_report(shared: &Shared, awaited: &Awaited) -> Result<bool> {
        Self::turn_report(shared, awaited, awaited.report_turn, None)
    }

    /// Waits for no reply of `child` any more, whatever turn it was to come in.
    pub(super) fn await_no_report(shared: &Shared, parent: &SessionId, role: &str, child: &SessionId) -> Result<bool> {
        let of = Awaited { parent: parent.clone(), role: role.to_owned(), child: child.clone(), report_turn: 0 };
        Self::turn_report(shared, &of, 0, None)
    }

    /// Takes the reply `awaited` off what is waited for: whoever gets `true` is the one to bring it.
    pub(super) fn claim_report(shared: &Shared, awaited: &Awaited) -> Result<bool> {
        Self::turn_report(shared, awaited, 0, Some(awaited.report_turn))
    }

    /// Waits for `awaited` again once it was claimed and not brought, unless another is waited for since.
    pub(super) fn rearm_report(shared: &Shared, awaited: &Awaited) -> Result<bool> {
        Self::turn_report(shared, awaited, awaited.report_turn, Some(0))
    }

    /// Sets the turn whose reply is waited for to `to`, if it was `was`. The sidecar is part of what is
    /// asked for, as one that took its place counts its turns from 1 too.
    fn turn_report(shared: &Shared, of: &Awaited, to: u64, was: Option<u64>) -> Result<bool> {
        let turn = |turn: u64| i64::try_from(turn).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let Some(parent) = crate::store::lookup_row(tx, &of.parent)? else { return Ok(false) };
            let changed = tx.execute(
                "UPDATE session_roles SET report_turn = ?4
                 WHERE parent_session_id = ?1 AND role = ?2
                     AND CASE WHEN remote_host = ''
                         THEN child_session_id = (SELECT id FROM sessions WHERE public_id = ?3)
                         ELSE remote_child_id = ?3 END
                     AND (?5 IS NULL OR report_turn = ?5)",
                params![parent, of.role, of.child.0, turn(to), was.map(turn)],
            )?;
            Ok(changed > 0)
        })
    }

    pub(super) fn pending_local_return_by_child(shared: &Shared, child: &SessionId) -> Result<Option<Awaited>> {
        shared.store().read(|db| {
            let Some(c) = crate::store::lookup_row(db, child)? else { return Ok(None) };
            db.query_row(
                "SELECT p.public_id,
                        r.role,
                        c.public_id,
                        r.report_turn
                 FROM session_roles r
                 JOIN sessions p ON p.id = r.parent_session_id
                 JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.child_session_id = ?1 AND r.remote_host = '' AND r.report_turn > 0
                 LIMIT 1",
                params![c],
                |r| {
                    Ok(Awaited {
                        parent: SessionId(r.get(0)?),
                        role: r.get(1)?,
                        child: SessionId(r.get(2)?),
                        report_turn: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub(super) fn pending_local_returns_for_parent(shared: &Shared, parent: &SessionId) -> Result<Vec<Awaited>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(Vec::new()) };
            let mut stmt = db.prepare(
                "SELECT p.public_id,
                        r.role,
                        c.public_id,
                        r.report_turn
                 FROM session_roles r
                 JOIN sessions p ON p.id = r.parent_session_id
                 JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.parent_session_id = ?1 AND r.remote_host = '' AND r.report_turn > 0",
            )?;
            let rows = stmt.query_map([p], |r| {
                Ok(Awaited {
                    parent: SessionId(r.get(0)?),
                    role: r.get(1)?,
                    child: SessionId(r.get(2)?),
                    report_turn: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub(super) fn all_pending_sidecar_returns(shared: &Shared) -> Result<(Vec<Awaited>, Vec<RemoteReturnWatch>)> {
        shared.store().read(|db| {
            let mut stmt = db.prepare(
                "SELECT p.public_id,
                        r.role,
                        COALESCE(c.public_id, ''),
                        r.remote_host,
                        r.remote_child_id,
                        r.remote_computer,
                        r.report_turn
                 FROM session_roles r
                 JOIN sessions p ON p.id = r.parent_session_id
                 LEFT JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.report_turn > 0",
            )?;
            let mut local = Vec::new();
            let mut remote = Vec::new();
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let parent = SessionId(r.get(0)?);
                let role: String = r.get(1)?;
                let local_child: String = r.get(2)?;
                let remote_host: String = r.get(3)?;
                let remote_child: String = r.get(4)?;
                let remote_computer: String = r.get(5)?;
                let report_turn = u64::try_from(r.get::<_, i64>(6)?).unwrap_or(0);
                if report_turn == 0 {
                    continue;
                }
                if !remote_host.is_empty() && !remote_child.is_empty() {
                    remote.push(RemoteReturnWatch {
                        handle: role.clone(),
                        awaited: Awaited { parent, role, child: SessionId(remote_child), report_turn },
                        peer_id: HostId(remote_host),
                        peer_computer: remote_computer,
                    });
                } else {
                    local.push(Awaited { parent, role, child: SessionId(local_child), report_turn });
                }
            }
            Ok((local, remote))
        })
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{SessionSidecar, SidecarAccess};

    use super::*;

    #[test]
    fn a_reply_is_waited_for_again_unless_another_is_since() {
        let dir = std::env::temp_dir().join(format!("icebow-rearm-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = crate::host::shared::Shared::open(&dir).unwrap();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let parent = {
            let ev = shared.store().start("Main", "Working", &[], taken, None).unwrap();
            let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
            session.id
        };
        let child = {
            let role = SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: parent.clone(),
                parent_host: None,
                access: SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            };
            let ev = shared.store().begin_role("Review", "Working", &[], taken, &role).unwrap();
            let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
            session.id
        };
        Sessions::bind_sidecar_child(
            &shared,
            &parent,
            "codex-acp",
            &child,
            icebow_proto::SidecarContextMode::Auto,
            0,
            "",
        )
        .unwrap();
        let in_turn = |turn| Awaited {
            parent: parent.clone(),
            role: "codex-acp".into(),
            child: child.clone(),
            report_turn: turn,
        };
        assert!(Sessions::await_report(&shared, &in_turn(1)).unwrap());
        assert!(Sessions::claim_report(&shared, &in_turn(1)).unwrap());
        assert!(!Sessions::claim_report(&shared, &in_turn(1)).unwrap());
        assert!(Sessions::rearm_report(&shared, &in_turn(1)).unwrap());
        Sessions::await_report(&shared, &in_turn(2)).unwrap();
        assert!(!Sessions::rearm_report(&shared, &in_turn(1)).unwrap());
        let of_another = Awaited { child: parent.clone(), ..in_turn(2) };
        assert!(!Sessions::claim_report(&shared, &of_another).unwrap());
        assert!(Sessions::claim_report(&shared, &in_turn(2)).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
