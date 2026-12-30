//! The rows of the sidebar inbox: a session with those listed under it, and what can be done to them.

use std::{path::PathBuf, rc::Rc};

use icebow_proto::{Call, SessionId, SessionSummary};
use nsh_core::prelude::*;

use crate::{
    desk::{
        Desk,
        order::{InboxBucket, SessionKey, SidecarActivity, at_work, led_team, needs_you, resting, team_inbox_summary},
        settling::{
            GroupedContext, RowStanding, send_settle_targets, session_can_archive_with, unsettled_member_targets,
            with_grouped_threads,
        },
    },
    host::Host,
    i18n::tr_args,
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

/// Builds lightweight sidebar threads directly from borrowed host session slices without cloning
/// any [`SessionSummary`] values.
pub(super) fn build_inbox_threads(desk: Desk) -> Vec<SessionThread> {
    let hosts = desk.hosts();
    with_grouped_threads(desk, &hosts, true, |ctx| {
        let GroupedContext { index, indexed_sidecars, by_key, specs } = ctx;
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
}

#[derive(Clone)]
pub(super) struct RowThread {
    pub(super) standing: Rc<dyn Fn() -> RowStanding>,
    pub(super) on_settle: Rc<dyn Fn()>,
    pub(super) on_archive: Rc<dyn Fn()>,
}
