//! Members of a team led from here that go on at another computer, or come back from one.

use anyhow::{Result, bail};
use icebow_proto::{HostId, NO_POSTS, SessionId, SessionTeam, THIS_COMPUTER, TeamMemberState};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{TeamMut, chosen_value, load_snapshot_in, recompute_root_meta_in, state_as_str};
use crate::store::{lookup_row, now_ms, summaries::state_named};

/// Where a member goes on, and with which agent.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MemberGoesOn<'a> {
    pub member: &'a SessionId,
    /// The computer it was on, which is the one to say so: none when that is this one.
    pub from: Option<&'a HostId>,
    pub to: &'a HostId,
    pub computer: &'a str,
    pub agent_id: &'a str,
    pub agent_name: &'a str,
}

/// What is known here of a member that leaves this computer, for its team to show until the other
/// computer tells more.
struct Known {
    title: String,
    agent: String,
    chosen: Option<String>,
    state: TeamMemberState,
    says: String,
    tasks: Option<String>,
    branch: Option<String>,
}

fn known_here(tx: &Transaction<'_>, session: &SessionId) -> Result<Option<Known>> {
    let known = tx.query_row(
        "SELECT title, COALESCE(agent, ''), chosen, state, COALESCE(settled, 0), COALESCE(turns, 0), says, tasks,
                (SELECT branch FROM session_projects WHERE session_id = sessions.id ORDER BY position LIMIT 1)
         FROM sessions WHERE public_id = ?1",
        [&session.0],
        |row| {
            let (state, says): (String, String) = (row.get(3)?, row.get(6)?);
            let turns = row.get::<_, i64>(5)?.max(0) as u64;
            Ok(Known {
                title: row.get(0)?,
                agent: row.get(1)?,
                chosen: row.get(2)?,
                state: TeamMemberState::from_session(state_named(&state), row.get(4)?, turns, &says),
                says,
                tasks: row.get(7)?,
                branch: row.get(8)?,
            })
        },
    );
    Ok(known.optional()?)
}

/// Has the team of `root` know a member by the computer it goes on at. Gives the team, or nothing when
/// the member was not on the computer that says so; one that is known to be there stays as it is.
pub(super) fn member_goes_on_in(
    db: &mut Connection,
    root: &SessionId,
    goes_on: &MemberGoesOn<'_>,
    max_wakes: u32,
) -> Result<TeamMut> {
    let &MemberGoesOn { member, from, to, computer, agent_id, agent_name } = goes_on;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(root_row) = lookup_row(&tx, root)? else { return Ok(TeamMut::MaybeUpdated(None)) };
    let on: Option<(String, String)> = tx
        .query_row(
            "SELECT remote_host, remote_agent_name FROM team_members WHERE root_session_id = ?1 AND member_key = ?2",
            params![root_row, member.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((on, had_agent)) = on else { return Ok(TeamMut::MaybeUpdated(None)) };
    if on == to.0 {
        return Ok(TeamMut::MaybeUpdated(
            load_snapshot_in(&tx, root_row, NO_POSTS, max_wakes)?.map(|team| (team, None)),
        ));
    }
    if on != from.map_or("", |from| from.0.as_str()) {
        return Ok(TeamMut::MaybeUpdated(None));
    }
    let now = now_ms();
    let had_agent = match known_here(&tx, member)?.filter(|_| from.is_none()) {
        Some(known) => {
            let of = |key: &str| chosen_value(known.chosen.as_deref(), key);
            let effort = of("thought_level").or_else(|| of("reasoning_effort")).or_else(|| of("effort"));
            tx.execute(
                "UPDATE team_members SET
                    remote_title = ?3, remote_model = ?4, remote_effort = ?5, remote_branch = ?6, remote_state = ?7,
                    remote_activity = ?8, remote_tasks = COALESCE(?9, '[]'), remote_request_title = NULL
                 WHERE root_session_id = ?1 AND member_key = ?2",
                params![
                    root_row,
                    member.0,
                    known.title,
                    of("model").unwrap_or_default(),
                    effort.unwrap_or_default(),
                    known.branch.unwrap_or_default(),
                    state_as_str(known.state),
                    known.says,
                    known.tasks,
                ],
            )?;
            known.agent
        }
        None => had_agent,
    };
    // Each computer numbers what it tells of a member by itself. What one agent was set to is not
    // another's, and an agent is known by its name on all of them.
    tx.execute(
        "UPDATE team_members SET
            member_session_id = NULL, remote_host = ?3, remote_session_id = ?2, remote_computer = ?4,
            remote_agent_id = ?5, remote_agent_name = ?6, remote_sync_seq = 0,
            remote_model = CASE WHEN ?7 THEN remote_model ELSE '' END,
            remote_effort = CASE WHEN ?7 THEN remote_effort ELSE '' END,
            updated_ms = ?8
         WHERE root_session_id = ?1 AND member_key = ?2",
        params![root_row, member.0, to.0, computer, agent_id, agent_name, agent_name == had_agent, now],
    )?;
    child_is_on(&tx, member, &to.0)?;
    tx.execute("UPDATE teams SET updated_ms = ?2 WHERE root_session_id = ?1", params![root_row, now])?;
    let event = recompute_root_meta_in(&tx, root_row)?;
    let team = load_snapshot_in(&tx, root_row, NO_POSTS, max_wakes)?;
    tx.commit()?;
    Ok(TeamMut::MaybeUpdated(team.map(|team| (team, event))))
}

/// Has the team of a session that came here from the computer `from` know it as one on this computer, if
/// it is led from here, where it has to be known on that one until now. `row` is where the session is
/// kept, with the team it says it is in.
pub(in crate::store) fn member_came(tx: &Transaction<'_>, row: i64, session: &SessionId, from: &HostId) -> Result<()> {
    let team: Option<String> = tx.query_row("SELECT team_meta FROM sessions WHERE id = ?1", [row], |row| row.get(0))?;
    let Some(team) = team.and_then(|kept| serde_json::from_str::<SessionTeam>(&kept).ok()) else { return Ok(()) };
    if team.is_root || team.root_host.is_some() {
        return Ok(());
    }
    let came = tx.execute(
        "UPDATE team_members SET
            member_session_id = ?3, remote_host = '', remote_session_id = '', remote_computer = '',
            remote_title = '', remote_agent_id = '', remote_agent_name = '', remote_model = '', remote_effort = '',
            remote_branch = '', remote_activity = '', remote_tasks = '[]', remote_request_title = NULL,
            remote_sync_seq = 0, updated_ms = ?4
         WHERE root_session_id = ?1 AND member_key = ?2 AND remote_host = ?5",
        params![lookup_row(tx, &team.root)?, session.0, row, now_ms(), from.0],
    )?;
    if came != 1 {
        bail!("Its team here does not know it on the computer it comes from.")
    }
    child_is_on(tx, session, THIS_COMPUTER)
}

/// Has the sessions here that started `child` know it by the computer it is on now.
fn child_is_on(tx: &Transaction<'_>, child: &SessionId, host: &str) -> Result<()> {
    tx.execute(
        "UPDATE OR REPLACE session_children SET child_host = ?2 WHERE child_session = ?1",
        params![child.0, host],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use icebow_proto::{SessionState, TeamMember};

    use super::*;
    use crate::store::{
        Store,
        team::{
            TeamInfo, TeamOp, TeamQuery,
            tests::{open_test_session, temp_store},
        },
    };

    fn member(store: &Store, root: &SessionId) -> TeamMember {
        let op = TeamQuery::Snapshot { session: root, since_post: None, max_wakes: 24 };
        let TeamInfo::Snapshot(Some(mut team)) = store.team_query(op).unwrap() else { panic!("expected a team") };
        assert_eq!(team.members.len(), 1, "it is in it once");
        team.members.remove(0)
    }

    /// Whether the team of `root` knows `member` to be at `to` once `from` says so.
    fn goes_on(store: &mut Store, root: &SessionId, member: &SessionId, from: Option<&str>, to: &str) -> bool {
        let (from, to) = (from.map(|from| HostId(from.into())), HostId(to.into()));
        let computer = to.0.to_uppercase();
        let goes_on = MemberGoesOn {
            member,
            from: from.as_ref(),
            to: &to,
            computer: &computer,
            agent_id: "agy",
            agent_name: "Antigravity",
        };
        let op = TeamOp::MemberGoesOn { root, goes_on: &goes_on, max_wakes: 24 };
        let TeamMut::MaybeUpdated(knows) = store.team_mutate(op).unwrap() else { panic!("expected MaybeUpdated") };
        knows.is_some()
    }

    #[test]
    fn a_member_is_known_by_the_computer_it_goes_on_at_as_the_one_it_was_on_says() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Refactor auth", "Working");
        let child = open_test_session(&mut store, "Write the tests", "Working");
        store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member: &child }).unwrap();
        store.add_child(&root, &HostId(THIS_COMPUTER.into()), &child).unwrap();
        store.settle(&child, SessionState::Done, "All of them pass.").unwrap();
        let on = |store: &Store| -> String {
            let on = "SELECT child_host FROM session_children WHERE child_session = ?1";
            store.db.query_row(on, [&child.0], |row| row.get(0)).unwrap()
        };

        assert!(!goes_on(&mut store, &root, &child, Some("mini"), "pc"), "it was never there");
        assert_eq!(member(&store, &root).host, None);
        assert!(goes_on(&mut store, &root, &child, None, "pc"));
        let known = member(&store, &root);
        assert_eq!((known.host, known.computer.as_str()), (Some(HostId("pc".into())), "PC"));
        assert_eq!((known.title.as_str(), known.activity.as_str()), ("Write the tests", "All of them pass."));
        assert_eq!((known.state, known.agent_name.as_str()), (TeamMemberState::Waiting, "Antigravity"));
        assert_eq!((known.parent, on(&store).as_str()), (Some(root.clone()), "pc"));

        // Only the computer it is on says where it goes, and once is as good as twice.
        assert!(!goes_on(&mut store, &root, &child, None, "mini"));
        assert!(goes_on(&mut store, &root, &child, Some("pc"), "mini"));
        assert!(goes_on(&mut store, &root, &child, Some("pc"), "mini"));
        assert!(!goes_on(&mut store, &root, &child, Some("pc"), "attic"));
        let known = member(&store, &root);
        assert_eq!((known.host, known.title.as_str()), (Some(HostId("mini".into())), "Write the tests"));
        assert_eq!(on(&store), "mini");
    }

    #[test]
    fn a_member_that_comes_home_is_one_of_this_computer_again() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Refactor auth", "Working");
        let child = open_test_session(&mut store, "Write the tests", "Working");
        store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member: &child }).unwrap();
        store.add_child(&root, &HostId(THIS_COMPUTER.into()), &child).unwrap();
        assert!(goes_on(&mut store, &root, &child, None, "pc"));

        let row = lookup_row(&store.db, &child).unwrap().unwrap();
        let comes = |store: &mut Store, from: &str| {
            let tx = store.db.transaction().unwrap();
            let came = member_came(&tx, row, &child, &HostId(from.into()));
            tx.commit().unwrap();
            came.is_ok()
        };
        let in_team = |store: &Store, team: &SessionTeam| {
            let kept = serde_json::to_string(team).unwrap();
            store.db.execute("UPDATE sessions SET team_meta = ?1 WHERE id = ?2", params![kept, row]).unwrap();
        };
        // One of a team led from another computer is none of this one's.
        in_team(&store, &SessionTeam::member(root.clone(), Some((HostId("mac".into()), "RockyMac".into()))));
        assert!(comes(&mut store, "pc"));
        assert_eq!(member(&store, &root).host, Some(HostId("pc".into())));
        in_team(&store, &SessionTeam::member(root.clone(), None));
        assert!(!comes(&mut store, "mini"), "it is not known there");
        assert_eq!(member(&store, &root).host, Some(HostId("pc".into())));
        assert!(comes(&mut store, "pc"));
        let known = member(&store, &root);
        assert_eq!((known.host, known.computer.as_str(), known.session), (None, "", child.clone()));
        let on: String = store.db.query_row("SELECT child_host FROM session_children", [], |row| row.get(0)).unwrap();
        assert_eq!(on, THIS_COMPUTER);
    }
}
