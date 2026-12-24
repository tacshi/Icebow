//! Moving panes between the windows (tabs) of a Rex session: a whole tab into a split of another
//! one, and a split pane out into a tab of its own. Both show at once in the cached list and hold
//! there until Rex confirms them.

use icebow_proto::{Call, RexSessionInfo, RexSplitDirection, RexSplitSide, RexWindowInfo};
use nsh_core::{prelude::*, time::unix_ms};

use super::{
    Host, PENDING_REX_OP_TTL_MS, PendingRexOp, layout_contains, layout_insert_beside, lift_block, push_solo_window,
    rebuild_window_block_ids, same_host_key,
};
use crate::i18n::tr;

impl Host {
    /// Moves the whole tab holding `block` into a split beside `anchor_block`.
    pub(crate) fn rex_merge_window(
        &self,
        host: String,
        session: String,
        block: String,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    ) {
        self.regroup(
            &host,
            &session,
            |s| {
                let source = window_of(s, &block)?.clone();
                merge_window(s, &source, &anchor_block, direction, side).then(|| PendingRexOp::MergeWindow {
                    source,
                    anchor_block: anchor_block.clone(),
                    direction,
                    side,
                })
            },
            Call::RexMergeWindow {
                host: host.clone(),
                session: session.clone(),
                block: block.clone(),
                anchor_block: anchor_block.clone(),
                direction,
                side,
            },
        );
    }

    /// Moves `block` out of its split into a tab of its own.
    pub(crate) fn rex_break_pane(&self, host: String, session: String, block: String) {
        self.regroup(
            &host,
            &session,
            |s| break_pane(s, &block).then(|| PendingRexOp::BreakPane { block: block.clone() }),
            Call::RexBreakPane { host: host.clone(), session: session.clone(), block: block.clone() },
        );
    }

    /// Shows `change` in the cached list and asks Rex for it with `call`. Does nothing when the
    /// change no longer applies, as when a pane closed while it was being dragged.
    fn regroup(
        &self,
        host: &str,
        session: &str,
        change: impl FnOnce(&mut RexSessionInfo) -> Option<PendingRexOp>,
        call: Call,
    ) {
        let mut done = None;
        self.rex_list.update(|list| {
            done = list
                .iter_mut()
                .flat_map(|list| &mut list.hosts)
                .find(|h| same_host_key(&h.id, host) || same_host_key(&h.label, host))
                .and_then(|h| h.sessions.iter_mut().find(|s| s.session_id == session))
                .and_then(change);
        });
        let Some(op) = done else { return };
        let id = self.rex_pending_ops.with(|pending| pending.push(host.to_owned(), session.to_owned(), unix_ms(), op));
        if !self.ask(call) {
            self.rex_pending_ops.with(|pending| pending.remove(id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
            return;
        }
        // Rex may refuse, and the list it sends then still gets this change laid over it. Once the
        // change has had its time, a fresh list shows what really happened.
        let host = *self;
        self.task(async move {
            timer(std::time::Duration::from_millis(PENDING_REX_OP_TTL_MS as u64 + 100)).await;
            host.rex_refresh_list(None);
        });
    }
}

fn window_of<'a>(s: &'a RexSessionInfo, block: &str) -> Option<&'a RexWindowInfo> {
    s.windows.iter().find(|w| w.block_ids.iter().any(|id| id == block))
}

/// Whether every pane of `source` stands in the window of `anchor_block`.
pub(super) fn is_merged(s: &RexSessionInfo, source: &RexWindowInfo, anchor_block: &str) -> bool {
    window_of(s, anchor_block).is_some_and(|target| source.block_ids.iter().all(|id| target.block_ids.contains(id)))
}

/// Puts the panes of `source` in a split beside `anchor_block`, arranged as they were, wherever
/// they stand now. Returns false and changes nothing when a pane is gone or already with the anchor.
pub(super) fn merge_window(
    s: &mut RexSessionInfo,
    source: &RexWindowInfo,
    anchor_block: &str,
    direction: RexSplitDirection,
    side: RexSplitSide,
) -> bool {
    let anchored = |w: &RexWindowInfo| w.layout.as_ref().is_some_and(|l| layout_contains(l, anchor_block));
    let all_here = source.block_ids.iter().all(|id| window_of(s, id).is_some());
    let Some(moved) = source.layout.as_ref() else { return false };
    if !all_here || source.block_ids.iter().any(|id| id == anchor_block) || !s.windows.iter().any(anchored) {
        return false;
    }
    for block in &source.block_ids {
        lift_block(s, block);
    }
    let Some(target) = s.windows.iter_mut().find(|w| anchored(w)) else { return false };
    target.layout = target.layout.take().map(|l| layout_insert_beside(l, anchor_block, moved, direction, side));
    target.floating_layers.extend(
        source
            .floating_layers
            .iter()
            .cloned()
            .map(|layer| icebow_proto::RexFloatingLayerInfo { minimized: false, ..layer }),
    );
    target.focused_block_id = source.focused_block_id.clone().or_else(|| source.block_ids.first().cloned());
    target.zoomed_block_id = None;
    rebuild_window_block_ids(target);
    s.active_window_id = Some(target.window_id.clone());
    true
}

/// Puts `block` in a window of its own. Returns false when it is gone or already alone.
pub(super) fn break_pane(s: &mut RexSessionInfo, block: &str) -> bool {
    if window_of(s, block).is_none_or(|w| w.block_ids.len() < 2) {
        return false;
    }
    lift_block(s, block);
    push_solo_window(s, block);
    true
}

#[cfg(test)]
mod tests {
    use icebow_proto::{RexBlockInfo, RexHostDetail, RexLayoutNode, RexListSnapshot};

    use super::{super::PendingRexQueue, *};

    fn leaf(id: &str) -> RexLayoutNode {
        RexLayoutNode::Block { block_id: id.into() }
    }

    fn split(direction: RexSplitDirection, before: RexLayoutNode, after: RexLayoutNode) -> RexLayoutNode {
        RexLayoutNode::Split {
            split_id: String::new(),
            direction,
            ratio: 0.5,
            before: Box::new(before),
            after: Box::new(after),
        }
    }

    fn window(id: &str, layout: RexLayoutNode) -> RexWindowInfo {
        let mut win = RexWindowInfo { window_id: id.into(), layout: Some(layout), ..RexWindowInfo::default() };
        rebuild_window_block_ids(&mut win);
        win.focused_block_id = win.block_ids.last().cloned();
        win
    }

    fn session(windows: Vec<RexWindowInfo>) -> RexSessionInfo {
        let blocks = windows
            .iter()
            .flat_map(|w| &w.block_ids)
            .map(|id| RexBlockInfo { block_id: id.clone(), ..RexBlockInfo::default() })
            .collect();
        RexSessionInfo { session_id: "s".into(), windows, blocks, ..RexSessionInfo::default() }
    }

    fn listed(session: RexSessionInfo) -> RexListSnapshot {
        RexListSnapshot {
            hosts: vec![RexHostDetail { id: "h".into(), sessions: vec![session], ..RexHostDetail::default() }],
            ..RexListSnapshot::default()
        }
    }

    use RexSplitDirection::{Horizontal, Vertical};

    #[test]
    fn a_merged_tab_keeps_its_arrangement_and_its_old_window_closes() {
        let mut s = session(vec![window("w1", leaf("a")), window("w2", split(Vertical, leaf("b"), leaf("c")))]);
        let source = s.windows[1].clone();
        assert!(merge_window(&mut s, &source, "a", Horizontal, RexSplitSide::Before));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].layout, Some(split(Horizontal, split(Vertical, leaf("b"), leaf("c")), leaf("a"))));
        assert_eq!(s.windows[0].focused_block_id.as_deref(), Some("c"));
        assert!(is_merged(&s, &source, "a"));
        assert!(!merge_window(&mut s, &source, "b", Horizontal, RexSplitSide::Before), "not beside itself");
    }

    #[test]
    fn a_broken_out_pane_gets_a_tab_and_a_lone_pane_stays_put() {
        let mut s = session(vec![window("w1", split(Horizontal, leaf("a"), leaf("b")))]);
        assert!(break_pane(&mut s, "a"));
        let blocks: Vec<_> = s.windows.iter().map(|w| w.block_ids.clone()).collect();
        assert_eq!(blocks, [["b"], ["a"]]);
        assert_eq!(s.active_window_id, Some(s.windows[1].window_id.clone()));
        assert!(!break_pane(&mut s, "a"));
        assert!(!break_pane(&mut s, "gone"));
    }

    #[test]
    fn lists_read_midway_do_not_undo_a_move_until_rex_confirms_it() {
        let before = session(vec![window("w1", leaf("a")), window("w2", split(Vertical, leaf("b"), leaf("c")))]);
        let midway = session(vec![window("w1", split(Horizontal, leaf("a"), leaf("b"))), window("w2", leaf("c"))]);
        let whole = split(Horizontal, leaf("a"), split(Vertical, leaf("b"), leaf("c")));
        let after = session(vec![window("w1", whole.clone())]);

        let mut queue = PendingRexQueue::default();
        let source = before.windows[1].clone();
        let merge = PendingRexOp::MergeWindow {
            source,
            anchor_block: "a".into(),
            direction: Horizontal,
            side: RexSplitSide::After,
        };
        queue.push("h".into(), "s".into(), 0.0, merge);
        for stale in [before, midway] {
            let mut list = listed(stale);
            queue.reconcile(&mut list, 10.0);
            assert_eq!(list.hosts[0].sessions[0].windows.len(), 1);
            assert_eq!(list.hosts[0].sessions[0].windows[0].layout, Some(whole.clone()));
            assert_eq!(queue.len(), 1);
        }
        queue.reconcile(&mut listed(after), 20.0);
        assert!(queue.is_empty());
    }

    #[test]
    fn the_latest_move_of_a_pane_wins() {
        let mut queue = PendingRexQueue::default();
        let push = |queue: &mut PendingRexQueue, op| queue.push("h".into(), "s".into(), 0.0, op);
        push(&mut queue, PendingRexOp::BreakPane { block: "b".into() });
        push(
            &mut queue,
            PendingRexOp::MergeWindow {
                source: window("w2", leaf("b")),
                anchor_block: "a".into(),
                direction: Horizontal,
                side: RexSplitSide::After,
            },
        );
        assert_eq!(queue.len(), 1);
        push(&mut queue, PendingRexOp::BreakPane { block: "b".into() });
        assert_eq!(queue.len(), 1);
    }
}
