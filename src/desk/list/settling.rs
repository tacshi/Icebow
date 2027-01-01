//! Settling and archiving sessions: which can be, with those that belong with them, and doing so.

use std::{cmp::Reverse, collections::HashMap};

use icebow_proto::{Call, SessionId, SessionSummary};
use nsh_core::prelude::*;

use super::{
    moving::list_where_they_go_on,
    order::{
        HostIndex, InboxBucket, SessionKey, SidecarActivity, ThreadSpec, ended, group_session_threads_with, led_team,
    },
};
use crate::{desk::Desk, host::Host, i18n::tr};

fn index_sidecars<'a>(
    sidecars: &'a HashMap<SessionKey, SidecarActivity>,
    index: &HostIndex,
) -> HashMap<(usize, &'a str), &'a SidecarActivity> {
    if sidecars.is_empty() {
        return HashMap::new();
    }
    let mut map = HashMap::with_capacity(sidecars.len());
    for ((home, id), activity) in sidecars {
        if let Some(host_idx) = index.index_of_home(home) {
            map.insert((host_idx, id.0.as_str()), activity);
        }
    }
    map
}

/// A session by the place of its computer among those asked for, and its id.
pub(crate) type IndexedSessionKey<'a> = (usize, &'a str);

/// The sessions of every computer, borrowed, and how they are grouped into threads.
pub(crate) struct GroupedContext<'a> {
    pub(crate) index: HostIndex,
    pub(crate) indexed_sidecars: HashMap<IndexedSessionKey<'a>, &'a SidecarActivity>,
    pub(crate) by_key: HashMap<IndexedSessionKey<'a>, &'a SessionSummary>,
    pub(crate) specs: Vec<ThreadSpec<IndexedSessionKey<'a>>>,
}

pub(crate) fn with_grouped_threads<R>(
    desk: Desk,
    hosts: &[Host],
    structural_only: bool,
    f: impl FnOnce(GroupedContext<'_>) -> R,
) -> R {
    desk.with_sidecar_activity(|sidecars| {
        let run = |slices: &[(Host, &[SessionSummary])]| {
            let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
            let index = HostIndex::new(&slice_hosts);
            let indexed_sidecars = index_sidecars(sidecars, &index);
            let total_hint: usize = slices.iter().map(|(_, s)| s.len()).sum();
            let mut pairs: Vec<(IndexedSessionKey<'_>, &SessionSummary)> = Vec::with_capacity(total_hint);
            for (host_idx, (_, sessions)) in slices.iter().enumerate() {
                for session in *sessions {
                    if session.role.is_none() {
                        pairs.push(((host_idx, session.id.0.as_str()), session));
                    }
                }
            }
            list_where_they_go_on(&mut pairs, |(_, session)| session);
            pairs.sort_by_key(|(_, session)| Reverse(session.updated_ms));
            let by_key: HashMap<IndexedSessionKey<'_>, &SessionSummary> =
                pairs.iter().map(|&(k, session)| (k, session)).collect();
            // One that asked and moved since is found by its id, which no other session has.
            let by_id: HashMap<&str, IndexedSessionKey<'_>> = pairs.iter().map(|&(key, _)| (key.1, key)).collect();
            let specs = group_session_threads_with(
                &pairs,
                |k| indexed_sidecars.get(k).copied(),
                |&(host_idx, _), asker| {
                    let id = asker.session.0.as_str();
                    let asked_from = index.resolve_asker_host(host_idx, asker).map(|host| (host, id));
                    asked_from.filter(|key| by_key.contains_key(key)).or_else(|| by_id.get(id).copied())
                },
                |&(host_idx, _), session| index.resolve_bot_plugin_group(host_idx, session),
            );
            f(GroupedContext { index, indexed_sidecars, by_key, specs })
        };
        if structural_only {
            crate::host::with_all_sessions_structural(hosts, run)
        } else {
            crate::host::with_all_sessions(hosts, run)
        }
    })
}

/// What can be done with a session, together with those its row stands for.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RowStanding {
    pub(crate) can_settle: bool,
    pub(crate) can_archive: bool,
    pub(crate) keep_prominent: bool,
}

pub(crate) fn session_can_archive_with(session: &SessionSummary, has_active_sidecars: bool) -> bool {
    !session.archived && ended(session) && !(session.role.is_none() && has_active_sidecars)
}

pub(crate) fn session_can_archive(desk: Desk, host: Host, session: &SessionSummary) -> bool {
    !session.archived && ended(session) && !(session.role.is_none() && desk.has_active_sidecars(host, &session.id))
}

pub(crate) fn single_row_standing(desk: Desk, host: Host, session: &SessionSummary) -> RowStanding {
    let can_archive = session_can_archive(desk, host, session);
    RowStanding { can_settle: can_archive && !session.settled, can_archive, keep_prominent: false }
}

pub(crate) fn unsettled_member_targets<'a>(
    root: (Host, &SessionId, bool),
    children: impl IntoIterator<Item = (Host, &'a SessionId, bool)>,
) -> Vec<(Host, SessionId)> {
    let mut targets = Vec::new();
    for (host, id, settled) in children {
        if !settled {
            targets.push((host, id.clone()));
        }
    }
    if !root.2 || targets.is_empty() {
        targets.push((root.0, root.1.clone()));
    }
    targets
}

pub(crate) fn send_settle_targets(targets: Vec<(Host, SessionId)>) {
    for (host, session) in targets {
        host.command(Call::Settle { session });
    }
}

pub(crate) fn thread_standing(desk: Desk, host: Host, id: &SessionId) -> RowStanding {
    let hosts = desk.hosts();
    let found = with_grouped_threads(desk, &hosts, true, |ctx| {
        let GroupedContext { index, indexed_sidecars, by_key, specs } = ctx;
        let target_host_idx = host.with_home(|home| index.index_of_home(home))?;
        let target_key = (target_host_idx, id.0.as_str());
        let spec = specs.into_iter().find(|s| s.root == target_key)?;
        let can_archive = if let Some(&root) = by_key.get(&spec.root) {
            let root_ok =
                session_can_archive_with(root, indexed_sidecars.get(&spec.root).is_some_and(|sc| sc.is_active()));
            if spec.plugin_grouped && !spec.children.is_empty() {
                root_ok
                    && spec.children.iter().filter_map(|(ck, _)| by_key.get(ck).map(|&s| (ck, s))).all(|(ck, child)| {
                        session_can_archive_with(child, indexed_sidecars.get(ck).is_some_and(|sc| sc.is_active()))
                    })
            } else {
                root_ok
            }
        } else {
            false
        };
        Some(RowStanding {
            can_settle: spec.can_settle,
            can_archive,
            keep_prominent: spec.bucket != InboxBucket::Settled,
        })
    });
    if let Some(standing) = found {
        return standing;
    }
    host.session(id).map(|session| single_row_standing(desk, host, &session)).unwrap_or_default()
}

/// Whether `id` on `host` can be settled: it is done, with all it leads, and not settled yet.
pub(crate) fn can_settle(desk: Desk, host: Host, id: &SessionId) -> bool {
    thread_standing(desk, host, id).can_settle
}

pub(crate) enum SettlePlan {
    Commands(Vec<(Host, SessionId)>),
    TeamBusy,
}

pub(crate) fn settle_plan(desk: Desk, host: Host, id: &SessionId) -> SettlePlan {
    untracked(|| {
        let hosts = desk.hosts();
        with_grouped_threads(desk, &hosts, false, |ctx| {
            let GroupedContext { index, by_key, specs, .. } = ctx;
            let Some(target_host_idx) = host.with_home(|home| index.index_of_home(home)) else {
                return SettlePlan::Commands(vec![(host, id.clone())]);
            };
            let target_key = (target_host_idx, id.0.as_str());
            if let Some(spec) = specs.into_iter().find(|s| s.root == target_key)
                && let Some(&root) = by_key.get(&spec.root)
                && (!spec.children.is_empty() || led_team(root).is_some())
            {
                if !spec.can_settle {
                    if spec.settled || !ended(root) {
                        return SettlePlan::Commands(vec![(host, id.clone())]);
                    }
                    return SettlePlan::TeamBusy;
                }
                let children = spec
                    .children
                    .iter()
                    .filter_map(|(ck, _)| by_key.get(ck).map(|&c| (index.host(ck.0), &c.id, c.settled)));
                return SettlePlan::Commands(unsettled_member_targets(
                    (index.host(spec.root.0), &root.id, root.settled),
                    children,
                ));
            }
            SettlePlan::Commands(vec![(host, id.clone())])
        })
    })
}

/// Settles `id` on `host`. When `(host, id)` leads a visible team or folded bot thread, settles
/// every unsettled session in it once all members have ended, and refuses if any member is still going.
pub(crate) fn settle_session(desk: Desk, host: Host, id: &SessionId) {
    match settle_plan(desk, host, id) {
        SettlePlan::Commands(targets) => send_settle_targets(targets),
        SettlePlan::TeamBusy => host.say(tr("app.sessions_team.cannot_settle_working")),
    }
}

/// Archives `id` on `host`, archiving all folded members together when `(host, id)` anchors a
/// folded bot-plugin thread.
pub(crate) fn archive_session(desk: Desk, host: Host, id: &SessionId) {
    let plan: Result<Vec<(Host, SessionId)>, ()> = untracked(|| {
        let hosts = desk.hosts();
        with_grouped_threads(desk, &hosts, false, |ctx| {
            let GroupedContext { index, indexed_sidecars, by_key, specs } = ctx;
            let Some(target_host_idx) = host.with_home(|home| index.index_of_home(home)) else {
                return Ok(Vec::new());
            };
            let target_key = (target_host_idx, id.0.as_str());
            let Some(spec) = specs.into_iter().find(|s| s.root == target_key) else {
                return Ok(Vec::new());
            };
            if !spec.plugin_grouped || spec.children.is_empty() {
                return Ok(Vec::new());
            }
            let all_archivable =
                by_key.get(&spec.root).is_some_and(|&r| {
                    session_can_archive_with(r, indexed_sidecars.get(&spec.root).is_some_and(|sc| sc.is_active()))
                }) && spec.children.iter().filter_map(|(ck, _)| by_key.get(ck).map(|&c| (ck, c))).all(|(ck, c)| {
                    session_can_archive_with(c, indexed_sidecars.get(ck).is_some_and(|sc| sc.is_active()))
                });
            if !all_archivable {
                return Err(());
            }
            let targets = spec
                .children
                .iter()
                .filter_map(|(ck, _)| {
                    let &c = by_key.get(ck)?;
                    (!c.archived).then(|| (index.host(ck.0), c.id.clone()))
                })
                .collect();
            Ok(targets)
        })
    });
    match plan {
        Err(()) => {
            host.say(tr("app.sessions_team.cannot_settle_working"));
            return;
        }
        Ok(targets) => {
            for (child_host, child_id) in targets {
                child_host.command(Call::Archive { session: child_id, archived: true });
            }
        }
    }
    host.command(Call::Archive { session: id.clone(), archived: true });
}
