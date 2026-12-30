//! Thread grouping, standing, and batch settle/archive actions for sidebar inbox rows.

use std::{collections::HashMap, rc::Rc};

use icebow_proto::{Call, SessionId, SessionSummary};
use nsh_core::prelude::*;

use super::gone;
use crate::{
    desk::{
        Desk, Listed,
        order::{
            InboxBucket, SessionKey, SidecarActivity, ThreadSpec, at_work, ended, group_session_threads, led_team,
            needs_you, resolve_asker_parent, resolve_bot_plugin_group, resting, team_inbox_summary,
        },
    },
    host::Host,
    i18n::{tr, tr_args},
    ui::SessionFoldTone,
};

#[derive(Clone, PartialEq)]
pub(super) struct NestedChild {
    pub(super) listed: Listed,
    pub(super) sidecars: SidecarActivity,
    pub(super) via_parent: Option<SharedString>,
}

#[derive(Clone, PartialEq)]
pub(super) struct SessionThread {
    pub(super) root: Listed,
    pub(super) bucket: InboxBucket,
    pub(super) can_settle: bool,
    pub(super) plugin_grouped: bool,
    pub(super) sidecars: SidecarActivity,
    pub(super) children: Vec<NestedChild>,
}

impl SessionThread {
    pub(super) fn key(&self) -> SessionKey {
        self.root.key()
    }

    /// How many sessions the row unfolds to list. A team with none to list here, its members archived
    /// or on computers this one is not paired with, counts them all, and opens the Team panel instead.
    pub(super) fn fold_count(&self) -> usize {
        if self.children.is_empty() {
            return led_team(&self.root.session).map_or(0, |team| team.total_members as usize);
        }
        self.children.len()
    }

    pub(super) fn fold_tone(&self) -> SessionFoldTone {
        if let Some(team) = led_team(&self.root.session) {
            if team.needs_you > 0 {
                return SessionFoldTone::Attention;
            }
            if team.working > 0 {
                return SessionFoldTone::Live;
            }
        }
        if self.children.iter().any(|c| needs_you(&c.listed.session) || c.sidecars.has_waiting()) {
            SessionFoldTone::Attention
        } else if self.children.iter().any(|c| at_work(&c.listed.session) || c.sidecars.has_working()) {
            SessionFoldTone::Live
        } else {
            SessionFoldTone::Neutral
        }
    }

    pub(super) fn promoted_summary(&self) -> Option<(SharedString, SessionFoldTone)> {
        let team_summary = led_team(&self.root.session).and_then(team_inbox_summary);
        if let Some((text, true, _)) = team_summary {
            return Some((SharedString::from(text), SessionFoldTone::Attention));
        }
        if !needs_you(&self.root.session) && self.sidecars.has_waiting() {
            return None;
        }
        if let Some((text, _, true)) = team_summary {
            return Some((SharedString::from(text), SessionFoldTone::Live));
        }
        if resting(&self.root.session) {
            let waiting =
                self.children.iter().filter(|c| needs_you(&c.listed.session) || c.sidecars.has_waiting()).count();
            if waiting > 0 {
                return Some((
                    tr_args("sessions.status.waiting_count", &[("count", &waiting)]),
                    SessionFoldTone::Attention,
                ));
            }
            if self.sidecars.has_working() {
                return None;
            }
            let working =
                self.children.iter().filter(|c| at_work(&c.listed.session) || c.sidecars.has_working()).count();
            if working > 0 {
                return Some((tr_args("sessions.status.working_count", &[("count", &working)]), SessionFoldTone::Live));
            }
        }
        if let Some((text, _, _)) = team_summary {
            return Some((SharedString::from(text), SessionFoldTone::Neutral));
        }
        None
    }

    pub(super) fn row_standing(&self, desk: Desk) -> RowStanding {
        let can_archive = if self.plugin_grouped && !self.children.is_empty() {
            session_can_archive(desk, self.root.host, &self.root.session)
                && self.children.iter().all(|c| session_can_archive(desk, c.listed.host, &c.listed.session))
        } else {
            session_can_archive(desk, self.root.host, &self.root.session)
        };
        RowStanding { can_settle: self.can_settle, can_archive, keep_prominent: self.bucket != InboxBucket::Settled }
    }

    pub(super) fn can_settle(&self) -> bool {
        self.can_settle
    }

    pub(super) fn settle(&self) {
        send_settle_targets(unsettled_member_targets(
            (self.root.host, &self.root.session.id, self.root.session.settled),
            self.children.iter().map(|c| (c.listed.host, &c.listed.session.id, c.listed.session.settled)),
        ));
    }

    pub(super) fn archive(&self) {
        if self.plugin_grouped && !self.children.is_empty() {
            for child in &self.children {
                if !child.listed.session.archived {
                    child
                        .listed
                        .host
                        .command(Call::Archive { session: child.listed.session.id.clone(), archived: true });
                }
            }
        }
        if !self.root.session.archived {
            self.root.host.command(Call::Archive { session: self.root.session.id.clone(), archived: true });
        }
    }

    pub(super) fn is_unfolded(&self, desk: Desk) -> bool {
        desk.is_unfolded(&self.key(), self.children.iter().map(|c| &c.listed))
    }

    pub(super) fn contains_open(&self, desk: Desk) -> bool {
        desk.is_open(&self.root.host, &self.root.session.id)
            || self.children.iter().any(|c| desk.is_open(&c.listed.host, &c.listed.session.id))
    }
}

pub(super) fn group_inbox_threads<'a>(
    sessions: &'a [Listed],
    sidecars: &HashMap<SessionKey, SidecarActivity>,
    hosts: &[Host],
) -> Vec<ThreadSpec<SessionKey>> {
    let pairs: Vec<(SessionKey, &'a SessionSummary)> =
        sessions.iter().map(|listed| (listed.key(), &listed.session)).collect();
    group_session_threads(
        &pairs,
        sidecars,
        |child_key, asker| resolve_asker_parent(child_key, asker, hosts),
        |key, session| resolve_bot_plugin_group(key, session, hosts),
    )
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
    let key = (host.place().home().clone(), id.clone());
    let sessions = desk.inbox_sessions();
    let sidecars = desk.sidecar_activity_map();
    let hosts = desk.hosts();
    if let Some(spec) = group_inbox_threads(&sessions, &sidecars, &hosts).into_iter().find(|s| s.root == key) {
        let by_key: HashMap<SessionKey, &Listed> = sessions.iter().map(|listed| (listed.key(), listed)).collect();
        let can_archive = if let Some(root) = by_key.get(&spec.root) {
            let root_ok = session_can_archive(desk, root.host, &root.session);
            if spec.plugin_grouped && !spec.children.is_empty() {
                root_ok
                    && spec
                        .children
                        .iter()
                        .filter_map(|(ck, _)| by_key.get(ck))
                        .all(|child| session_can_archive(desk, child.host, &child.session))
            } else {
                root_ok
            }
        } else {
            false
        };
        return RowStanding {
            can_settle: spec.can_settle,
            can_archive,
            keep_prominent: spec.bucket != InboxBucket::Settled,
        };
    }
    let session = host.session(id).unwrap_or_else(|| gone(id));
    single_row_standing(desk, host, &session)
}

pub(super) enum SettlePlan {
    Commands(Vec<(Host, SessionId)>),
    TeamBusy,
}

pub(super) fn settle_plan(desk: Desk, host: Host, id: &SessionId) -> SettlePlan {
    let key = (host.place().home().clone(), id.clone());
    let sessions = untracked(|| desk.inbox_sessions());
    let sidecars = untracked(|| desk.sidecar_activity_map());
    let hosts = untracked(|| desk.hosts());
    let specs = group_inbox_threads(&sessions, &sidecars, &hosts);
    if let Some(spec) = specs.into_iter().find(|s| s.root == key) {
        let by_key: HashMap<SessionKey, &Listed> = sessions.iter().map(|listed| (listed.key(), listed)).collect();
        if let Some(root) = by_key.get(&spec.root).copied()
            && (!spec.children.is_empty() || led_team(&root.session).is_some())
        {
            if !spec.can_settle {
                if spec.settled || !ended(&root.session) {
                    return SettlePlan::Commands(vec![(host, id.clone())]);
                }
                return SettlePlan::TeamBusy;
            }
            let children = spec
                .children
                .iter()
                .filter_map(|(ck, _)| by_key.get(ck).copied())
                .map(|c| (c.host, &c.session.id, c.session.settled));
            return SettlePlan::Commands(unsettled_member_targets(
                (root.host, &root.session.id, root.session.settled),
                children,
            ));
        }
    }
    SettlePlan::Commands(vec![(host, id.clone())])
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
    let key = (host.place().home().clone(), id.clone());
    let sessions = untracked(|| desk.inbox_sessions());
    let sidecars = untracked(|| desk.sidecar_activity_map());
    let hosts = untracked(|| desk.hosts());
    if let Some(spec) = group_inbox_threads(&sessions, &sidecars, &hosts).into_iter().find(|s| s.root == key)
        && spec.plugin_grouped
        && !spec.children.is_empty()
    {
        let by_key: HashMap<SessionKey, &Listed> = sessions.iter().map(|listed| (listed.key(), listed)).collect();
        let all_archivable = by_key.get(&spec.root).is_some_and(|r| session_can_archive(desk, r.host, &r.session))
            && spec
                .children
                .iter()
                .filter_map(|(ck, _)| by_key.get(ck))
                .all(|c| session_can_archive(desk, c.host, &c.session));
        if !all_archivable {
            host.say(tr("app.sessions_team.cannot_settle_working"));
            return;
        }
        for (ck, _) in &spec.children {
            if let Some(child) = by_key.get(ck)
                && !child.session.archived
            {
                child.host.command(Call::Archive { session: child.session.id.clone(), archived: true });
            }
        }
    }
    host.command(Call::Archive { session: id.clone(), archived: true });
}
