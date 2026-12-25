//! Moving panes between the windows (tabs) of a Rex session: a whole tab into a split of another
//! one, and a split pane out into a tab of its own. Both show at once in the cached list and hold
//! there until Rex confirms them.

use icebow_proto::{Call, RexSessionInfo, RexSplitDirection, RexSplitSide};
use nsh_core::{prelude::*, time::unix_ms};

use super::{
    Host,
    edits::{break_pane, merge_window, window_of},
    pending::{PENDING_REX_OP_TTL_MS, PendingRexOp, same_host_key},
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

#[cfg(test)]
mod tests {
    use icebow_proto::{RexBlockInfo, RexHostDetail, RexLayoutNode, RexListSnapshot, RexWindowInfo};

    use super::{
        super::{
            PendingRexQueue,
            edits::{is_merged, rebuild_window_block_ids},
        },
        *,
    };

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
