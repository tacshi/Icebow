//! Thread grouping, standing, and batch settle/archive actions for sidebar inbox rows.

use std::{cmp::Reverse, collections::HashMap, path::PathBuf, rc::Rc};

use icebow_proto::{Call, SessionId, SessionSummary};
use nsh_core::prelude::*;

use super::gone;
use crate::{
    desk::{
        Desk,
        order::{
            HostIndex, InboxBucket, SessionKey, SidecarActivity, at_work, ended, group_session_threads_with, led_team,
            needs_you, resting, team_inbox_summary,
        },
    },
    host::Host,
    i18n::{tr, tr_args},
    ui::SessionFoldTone,
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct NestedChild {
    pub(super) host: Host,
    pub(super) home: PathBuf,
    pub(super) id: SessionId,
    pub(super) via_parent: Option<SharedString>,
}

impl NestedChild {
    pub(super) fn key(&self) -> SessionKey {
        (self.home.clone(), self.id.clone())
    }
}

/// Lightweight structural representation of a sidebar thread. Intentionally excludes volatile
/// streaming fields (`says`, `updated_ms`, `turns`, etc.) so `all_threads`'s `Memo` stays equal
/// across streaming ticks and avoids re-diffing the inbox lists and rows.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SessionThread {
    pub(super) host: Host,
    pub(super) home: PathBuf,
    pub(super) id: SessionId,
    pub(super) bucket: InboxBucket,
    pub(super) can_settle: bool,
    pub(super) can_archive: bool,
    pub(super) plugin_grouped: bool,
    pub(super) fold_count: usize,
    pub(super) fold_tone: SessionFoldTone,
    pub(super) promoted_summary: Option<(SharedString, SessionFoldTone)>,
    pub(super) any_child_active: bool,
    pub(super) children: Vec<NestedChild>,
}

impl SessionThread {
    pub(super) fn key(&self) -> SessionKey {
        (self.home.clone(), self.id.clone())
    }

    pub(super) fn fold_count(&self) -> usize {
        self.fold_count
    }

    pub(super) fn fold_tone(&self) -> SessionFoldTone {
        self.fold_tone
    }

    pub(super) fn promoted_summary(&self) -> Option<(SharedString, SessionFoldTone)> {
        self.promoted_summary.clone()
    }

    pub(super) fn row_standing(&self) -> RowStanding {
        RowStanding {
            can_settle: self.can_settle,
            can_archive: self.can_archive,
            keep_prominent: self.bucket != InboxBucket::Settled,
        }
    }

    pub(super) fn can_settle(&self) -> bool {
        self.can_settle
    }

    pub(super) fn settle(&self) {
        let root_settled = untracked(|| self.host.session(&self.id)).is_some_and(|s| s.settled);
        let child_states: Vec<(Host, &SessionId, bool)> = self
            .children
            .iter()
            .map(|c| {
                let settled = untracked(|| c.host.session(&c.id)).is_some_and(|s| s.settled);
                (c.host, &c.id, settled)
            })
            .collect();
        send_settle_targets(unsettled_member_targets((self.host, &self.id, root_settled), child_states));
    }

    pub(super) fn archive(&self) {
        if self.plugin_grouped && !self.children.is_empty() {
            for child in &self.children {
                if untracked(|| child.host.session(&child.id)).is_some_and(|s| !s.archived) {
                    child.host.command(Call::Archive { session: child.id.clone(), archived: true });
                }
            }
        }
        if untracked(|| self.host.session(&self.id)).is_some_and(|s| !s.archived) {
            self.host.command(Call::Archive { session: self.id.clone(), archived: true });
        }
    }

    pub(super) fn is_unfolded(&self, desk: Desk) -> bool {
        desk.is_unfolded_light(&self.key(), self.any_child_active, self.children.iter().map(|c| (c.host, &c.id)))
    }

    pub(super) fn contains_open(&self, desk: Desk) -> bool {
        desk.is_open(&self.host, &self.id) || self.children.iter().any(|c| desk.is_open(&c.host, &c.id))
    }
}

fn session_can_archive_with(session: &SessionSummary, has_active_sidecars: bool) -> bool {
    !session.archived && ended(session) && !(session.role.is_none() && has_active_sidecars)
}

fn compute_fold_count(root: &SessionSummary, child_count: usize) -> usize {
    if child_count == 0 {
        return led_team(root).map_or(0, |team| team.total_members as usize);
    }
    child_count
}

fn compute_fold_tone(
    root: &SessionSummary,
    children: &[(&SessionSummary, Option<&SidecarActivity>)],
) -> SessionFoldTone {
    if let Some(team) = led_team(root) {
        if team.needs_you > 0 {
            return SessionFoldTone::Attention;
        }
        if team.working > 0 {
            return SessionFoldTone::Live;
        }
    }
    if children.iter().any(|(s, sc)| needs_you(s) || sc.is_some_and(SidecarActivity::has_waiting)) {
        SessionFoldTone::Attention
    } else if children.iter().any(|(s, sc)| at_work(s) || sc.is_some_and(SidecarActivity::has_working)) {
        SessionFoldTone::Live
    } else {
        SessionFoldTone::Neutral
    }
}

fn compute_promoted_summary(
    root: &SessionSummary,
    root_sidecars: Option<&SidecarActivity>,
    children: &[(&SessionSummary, Option<&SidecarActivity>)],
) -> Option<(SharedString, SessionFoldTone)> {
    let team_summary = led_team(root).and_then(team_inbox_summary);
    if let Some((text, true, _)) = team_summary {
        return Some((SharedString::from(text), SessionFoldTone::Attention));
    }
    if !needs_you(root) && root_sidecars.is_some_and(SidecarActivity::has_waiting) {
        return None;
    }
    if let Some((text, _, true)) = team_summary {
        return Some((SharedString::from(text), SessionFoldTone::Live));
    }
    if resting(root) {
        let waiting =
            children.iter().filter(|(s, sc)| needs_you(s) || sc.is_some_and(SidecarActivity::has_waiting)).count();
        if waiting > 0 {
            return Some((
                tr_args("sessions.status.waiting_count", &[("count", &waiting)]),
                SessionFoldTone::Attention,
            ));
        }
        if root_sidecars.is_some_and(SidecarActivity::has_working) {
            return None;
        }
        let working =
            children.iter().filter(|(s, sc)| at_work(s) || sc.is_some_and(SidecarActivity::has_working)).count();
        if working > 0 {
            return Some((tr_args("sessions.status.working_count", &[("count", &working)]), SessionFoldTone::Live));
        }
    }
    if let Some((text, _, _)) = team_summary {
        return Some((SharedString::from(text), SessionFoldTone::Neutral));
    }
    None
}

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

/// Builds lightweight sidebar threads directly from borrowed host session slices without cloning
/// any [`SessionSummary`] values.
pub(super) fn build_inbox_threads(desk: Desk) -> Vec<SessionThread> {
    let hosts = desk.hosts();
    desk.with_sidecar_activity(|sidecars| {
        crate::host::with_all_sessions_structural(&hosts, |slices| {
            let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
            let index = HostIndex::new(&slice_hosts);
            let indexed_sidecars = index_sidecars(sidecars, &index);
            let total_hint: usize = slices.iter().map(|(_, s)| s.len()).sum();
            let mut pairs: Vec<((usize, &str), &SessionSummary)> = Vec::with_capacity(total_hint);
            for (host_idx, (_, sessions)) in slices.iter().enumerate() {
                for session in *sessions {
                    if session.role.is_none() {
                        pairs.push(((host_idx, session.id.0.as_str()), session));
                    }
                }
            }
            pairs.sort_by_key(|(_, session)| Reverse(session.updated_ms));
            let by_key: HashMap<(usize, &str), &SessionSummary> =
                pairs.iter().map(|&(k, session)| (k, session)).collect();
            let specs = group_session_threads_with(
                &pairs,
                |k| indexed_sidecars.get(k).copied(),
                |&(host_idx, _), asker| {
                    let parent_host = index.resolve_asker_host(host_idx, asker)?;
                    Some((parent_host, asker.session.0.as_str()))
                },
                |&(host_idx, _), session| index.resolve_bot_plugin_group(host_idx, session),
            );
            let mut out = Vec::with_capacity(specs.len());
            for spec in specs {
                let Some(&root_session) = by_key.get(&spec.root) else { continue };
                let root_sc = indexed_sidecars.get(&spec.root).copied();
                let mut child_meta: Vec<(&SessionSummary, Option<&SidecarActivity>)> =
                    Vec::with_capacity(spec.children.len());
                let mut children: Vec<NestedChild> = Vec::with_capacity(spec.children.len());
                for (ck, via) in spec.children {
                    let Some(&child_session) = by_key.get(&ck) else { continue };
                    let child_sc = indexed_sidecars.get(&ck).copied();
                    child_meta.push((child_session, child_sc));
                    children.push(NestedChild {
                        host: index.host(ck.0),
                        home: index.home_buf(ck.0),
                        id: child_session.id.clone(),
                        via_parent: via.map(SharedString::from),
                    });
                }
                let root_can_archive =
                    session_can_archive_with(root_session, root_sc.is_some_and(SidecarActivity::is_active));
                let can_archive = if spec.plugin_grouped && !children.is_empty() {
                    root_can_archive
                        && child_meta
                            .iter()
                            .all(|(s, sc)| session_can_archive_with(s, sc.is_some_and(SidecarActivity::is_active)))
                } else {
                    root_can_archive
                };
                let any_child_active = child_meta
                    .iter()
                    .any(|(s, sc)| needs_you(s) || at_work(s) || sc.is_some_and(SidecarActivity::is_active));
                let fold_count = compute_fold_count(root_session, children.len());
                let fold_tone = compute_fold_tone(root_session, &child_meta);
                let promoted_summary = compute_promoted_summary(root_session, root_sc, &child_meta);
                out.push(SessionThread {
                    host: index.host(spec.root.0),
                    home: index.home_buf(spec.root.0),
                    id: root_session.id.clone(),
                    bucket: spec.bucket,
                    can_settle: spec.can_settle,
                    can_archive,
                    plugin_grouped: spec.plugin_grouped,
                    fold_count,
                    fold_tone,
                    promoted_summary,
                    any_child_active,
                    children,
                });
            }
            out
        })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RowStanding {
    pub(super) can_settle: bool,
    pub(super) can_archive: bool,
    pub(super) keep_prominent: bool,
}

#[derive(Clone)]
pub(super) struct RowThread {
    pub(super) standing: Rc<dyn Fn() -> RowStanding>,
    pub(super) on_settle: Rc<dyn Fn()>,
    pub(super) on_archive: Rc<dyn Fn()>,
}

pub(super) fn session_can_archive(desk: Desk, host: Host, session: &SessionSummary) -> bool {
    !session.archived && ended(session) && !(session.role.is_none() && desk.has_active_sidecars(host, &session.id))
}

pub(super) fn single_row_standing(desk: Desk, host: Host, session: &SessionSummary) -> RowStanding {
    let can_archive = session_can_archive(desk, host, session);
    RowStanding { can_settle: can_archive && !session.settled, can_archive, keep_prominent: false }
}

pub(super) fn unsettled_member_targets<'a>(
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

pub(super) fn send_settle_targets(targets: Vec<(Host, SessionId)>) {
    for (host, session) in targets {
        host.command(Call::Settle { session });
    }
}

pub(super) fn thread_standing(desk: Desk, host: Host, id: &SessionId) -> RowStanding {
    let hosts = desk.hosts();
    let found = desk.with_sidecar_activity(|sidecars| {
        crate::host::with_all_sessions_structural(&hosts, |slices| {
            let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
            let index = HostIndex::new(&slice_hosts);
            let target_host_idx = host.with_home(|home| index.index_of_home(home))?;
            let target_key = (target_host_idx, id.0.as_str());
            let indexed_sidecars = index_sidecars(sidecars, &index);
            let total_hint: usize = slices.iter().map(|(_, s)| s.len()).sum();
            let mut pairs: Vec<((usize, &str), &SessionSummary)> = Vec::with_capacity(total_hint);
            for (host_idx, (_, sessions)) in slices.iter().enumerate() {
                for session in *sessions {
                    if session.role.is_none() {
                        pairs.push(((host_idx, session.id.0.as_str()), session));
                    }
                }
            }
            pairs.sort_by_key(|(_, session)| Reverse(session.updated_ms));
            let by_key: HashMap<(usize, &str), &SessionSummary> =
                pairs.iter().map(|&(k, session)| (k, session)).collect();
            let spec = group_session_threads_with(
                &pairs,
                |k| indexed_sidecars.get(k).copied(),
                |&(host_idx, _), asker| {
                    let parent_host = index.resolve_asker_host(host_idx, asker)?;
                    Some((parent_host, asker.session.0.as_str()))
                },
                |&(host_idx, _), session| index.resolve_bot_plugin_group(host_idx, session),
            )
            .into_iter()
            .find(|s| s.root == target_key)?;
            let can_archive = if let Some(&root) = by_key.get(&spec.root) {
                let root_ok =
                    session_can_archive_with(root, indexed_sidecars.get(&spec.root).is_some_and(|sc| sc.is_active()));
                if spec.plugin_grouped && !spec.children.is_empty() {
                    root_ok
                        && spec.children.iter().filter_map(|(ck, _)| by_key.get(ck).map(|&s| (ck, s))).all(
                            |(ck, child)| {
                                session_can_archive_with(
                                    child,
                                    indexed_sidecars.get(ck).is_some_and(|sc| sc.is_active()),
                                )
                            },
                        )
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
        })
    });
    if let Some(standing) = found {
        return standing;
    }
    let session = host.session(id).unwrap_or_else(|| gone(id));
    single_row_standing(desk, host, &session)
}

pub(super) enum SettlePlan {
    Commands(Vec<(Host, SessionId)>),
    TeamBusy,
}

pub(super) fn settle_plan(desk: Desk, host: Host, id: &SessionId) -> SettlePlan {
    untracked(|| {
        let hosts = desk.hosts();
        desk.with_sidecar_activity(|sidecars| {
            crate::host::with_all_sessions(&hosts, |slices| {
                let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
                let index = HostIndex::new(&slice_hosts);
                let Some(target_host_idx) = host.with_home(|home| index.index_of_home(home)) else {
                    return SettlePlan::Commands(vec![(host, id.clone())]);
                };
                let target_key = (target_host_idx, id.0.as_str());
                let indexed_sidecars = index_sidecars(sidecars, &index);
                let mut pairs: Vec<((usize, &str), &SessionSummary)> = Vec::new();
                for (host_idx, (_, sessions)) in slices.iter().enumerate() {
                    for session in *sessions {
                        if session.role.is_none() {
                            pairs.push(((host_idx, session.id.0.as_str()), session));
                        }
                    }
                }
                pairs.sort_by_key(|(_, session)| Reverse(session.updated_ms));
                let by_key: HashMap<(usize, &str), &SessionSummary> =
                    pairs.iter().map(|&(k, session)| (k, session)).collect();
                let specs = group_session_threads_with(
                    &pairs,
                    |k| indexed_sidecars.get(k).copied(),
                    |&(host_idx, _), asker| {
                        let parent_host = index.resolve_asker_host(host_idx, asker)?;
                        Some((parent_host, asker.session.0.as_str()))
                    },
                    |&(host_idx, _), session| index.resolve_bot_plugin_group(host_idx, session),
                );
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
    })
}

/// Settles `id` on `host`. When `(host, id)` leads a visible team or folded bot thread, settles
/// every unsettled session in it once all members have ended, and refuses if any member is still going.
pub(in crate::screens::sessions) fn settle_session(desk: Desk, host: Host, id: &SessionId) {
    match settle_plan(desk, host, id) {
        SettlePlan::Commands(targets) => send_settle_targets(targets),
        SettlePlan::TeamBusy => host.say(tr("app.sessions_team.cannot_settle_working")),
    }
}

/// Archives `id` on `host`, archiving all folded members together when `(host, id)` anchors a
/// folded bot-plugin thread.
pub(super) fn archive_session(desk: Desk, host: Host, id: &SessionId) {
    let plan: Result<Vec<(Host, SessionId)>, ()> = untracked(|| {
        let hosts = desk.hosts();
        desk.with_sidecar_activity(|sidecars| {
            crate::host::with_all_sessions(&hosts, |slices| {
                let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
                let index = HostIndex::new(&slice_hosts);
                let Some(target_host_idx) = host.with_home(|home| index.index_of_home(home)) else {
                    return Ok(Vec::new());
                };
                let target_key = (target_host_idx, id.0.as_str());
                let indexed_sidecars = index_sidecars(sidecars, &index);
                let mut pairs: Vec<((usize, &str), &SessionSummary)> = Vec::new();
                for (host_idx, (_, sessions)) in slices.iter().enumerate() {
                    for session in *sessions {
                        if session.role.is_none() {
                            pairs.push(((host_idx, session.id.0.as_str()), session));
                        }
                    }
                }
                pairs.sort_by_key(|(_, session)| Reverse(session.updated_ms));
                let by_key: HashMap<(usize, &str), &SessionSummary> =
                    pairs.iter().map(|&(k, session)| (k, session)).collect();
                let Some(spec) = group_session_threads_with(
                    &pairs,
                    |k| indexed_sidecars.get(k).copied(),
                    |&(host_idx, _), asker| {
                        let parent_host = index.resolve_asker_host(host_idx, asker)?;
                        Some((parent_host, asker.session.0.as_str()))
                    },
                    |&(host_idx, _), session| index.resolve_bot_plugin_group(host_idx, session),
                )
                .into_iter()
                .find(|s| s.root == target_key) else {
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
