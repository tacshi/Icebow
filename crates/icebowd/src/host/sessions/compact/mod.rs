//! Session context compaction (`sessions.compact` and `/compact`), live ACP `usage_update`
//! tracking, and post-compaction token-delta backfilling.

pub(super) mod recap;
mod work;

use std::sync::{Arc, atomic::Ordering};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    CompactMode, CompactionStatus, CompactionTrigger, ContextUsage, Item, Point, SessionId, SessionState,
};

use super::{QueueClaim, Sessions};
use crate::{
    agent::{self, Ask},
    host::{asking::Ended, shared::Change},
    store::Taken,
};

const COMPACTING: &str = "Compacting context\u{2026}";
/// Minimum percentage token reduction required for an automatic compaction to count as effective
/// before loop-guard warnings or automatic re-compaction suppression engage.
const MIN_EFFECTIVE_REDUCTION_PCT: u64 = 15;
const INEFFECTIVE_COMPACTION_NOTE: &str =
    "Compaction freed less than 15% of context. Try Compact & reset (fresh handoff) for a clean context window.";

/// Loop and overflow guard state tracked per live session to detect ineffective or repeating
/// automatic compactions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CompactionGuard {
    pub last_auto_turn: Option<u64>,
    pub last_before_tokens: Option<u64>,
    pub last_after_tokens: Option<u64>,
    pub ineffective_streak: u8,
}

impl CompactionGuard {
    /// Returns `Some(true)` when compaction freed at least `15%` of `before` tokens,
    /// `Some(false)` when it freed less than `15%` (or grew), and `None` when token counts are
    /// unavailable.
    pub(super) fn assess_reduction(before: Option<u64>, after: Option<u64>) -> Option<bool> {
        let (before, after) = (before?, after?);
        if before == 0 {
            return None;
        }
        let max_effective = before.saturating_mul(100 - MIN_EFFECTIVE_REDUCTION_PCT) / 100;
        Some(after <= max_effective)
    }

    /// Records the outcome of a completed compaction once its `after_tokens` are known, returning
    /// a user-facing recovery note when an automatic compaction fails to free meaningful space.
    pub(super) fn record_completed(
        &mut self,
        turn: u64,
        trigger: CompactionTrigger,
        before: Option<u64>,
        after: Option<u64>,
    ) -> Option<&'static str> {
        self.last_before_tokens = before;
        self.last_after_tokens = after;
        if trigger == CompactionTrigger::Auto {
            self.last_auto_turn = Some(turn);
        }
        match Self::assess_reduction(before, after) {
            Some(true) => {
                self.ineffective_streak = 0;
                None
            }
            Some(false) => {
                self.ineffective_streak = self.ineffective_streak.saturating_add(1);
                (trigger == CompactionTrigger::Auto).then_some(INEFFECTIVE_COMPACTION_NOTE)
            }
            None => None,
        }
    }

    /// Whether a host- or plugin-driven automatic compaction should be skipped on `current_turn`
    /// because an automatic compaction just ran without freeing at least 15% of context.
    #[allow(dead_code)]
    pub(super) fn should_skip_auto(&self, current_turn: u64) -> bool {
        if self.ineffective_streak >= 1 {
            return true;
        }
        self.last_auto_turn.is_some_and(|prev| current_turn <= prev.saturating_add(1))
    }
}

/// In-flight or most recently completed compaction tracked on a live session so token counts can
/// be snapshotted before compaction and backfilled when the post-compaction `usage_update` arrives.
#[derive(Debug, Clone)]
pub(super) struct ActiveCompaction {
    pub id: String,
    pub trigger: CompactionTrigger,
    pub before_tokens: Option<u64>,
    pub after_tokens: Option<u64>,
    pub summary: String,
    pub status: CompactionStatus,
    pub error: Option<String>,
    pub awaiting_after_tokens: bool,
}

impl ActiveCompaction {
    pub(super) fn item(&self) -> Item {
        Item::Compacted {
            id: self.id.clone(),
            status: self.status,
            trigger: self.trigger,
            before_tokens: self.before_tokens,
            after_tokens: self.after_tokens,
            summary: self.summary.clone(),
            error: self.error.clone(),
        }
    }

    pub(super) fn says(&self) -> String {
        match self.status {
            CompactionStatus::InProgress => COMPACTING.to_owned(),
            CompactionStatus::Completed => match (self.before_tokens, self.after_tokens) {
                (Some(before), Some(after)) => format!(
                    "Compacted \u{00b7} {} \u{2192} {}",
                    ContextUsage::format_tokens(before),
                    ContextUsage::format_tokens(after),
                ),
                (None, Some(after)) => format!("Compacted \u{00b7} {} tokens", ContextUsage::format_tokens(after)),
                _ => "Compacted context".to_owned(),
            },
            CompactionStatus::Failed => match self.error.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
                Some(why) => format!("Compaction failed: {why}"),
                None => "Compaction failed".to_owned(),
            },
            CompactionStatus::Cancelled => "Compaction cancelled".to_owned(),
            CompactionStatus::Unknown => "Compacted context".to_owned(),
        }
    }
}

/// Parses a bare `/compact` or `/compact <focus instructions>` chat command.
/// Returns `None` for ordinary messages or unrelated slash commands like `/compaction`.
pub(super) fn parse_compact_slash(text: &str) -> Option<Option<String>> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?;
    let mut chars = rest.char_indices();
    let cmd_end = chars.find(|(_, ch)| ch.is_whitespace()).map_or(rest.len(), |(at, _)| at);
    if !rest[..cmd_end].eq_ignore_ascii_case("compact") {
        return None;
    }
    let focus = rest[cmd_end..].trim();
    Some((!focus.is_empty()).then(|| focus.to_owned()))
}

impl Sessions {
    /// Compacts a resting session via native ACP `session/compact`, native `/compact`, or
    /// host-driven fresh handoff (depending on `mode` and the agent's advertised capabilities).
    pub(crate) fn compact(
        self: &Arc<Self>,
        session: &SessionId,
        instructions: Option<String>,
        mode: CompactMode,
    ) -> Result<u64> {
        self.compact_inner(session, instructions, mode, None)
    }

    pub(super) fn compact_inner(
        self: &Arc<Self>,
        session: &SessionId,
        instructions: Option<String>,
        mode: CompactMode,
        queued: Option<&mut QueueClaim<'_>>,
    ) -> Result<u64> {
        self.store().stays_here(session)?;
        let summary = self.store().summary(session)?.context("That session is not on this host.")?;
        if matches!(summary.state, SessionState::Running | SessionState::Waiting) {
            bail!("It is working: compact once it is done, or stop it first.");
        }
        {
            let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let worktrees = self.store().worktrees(session)?;
            for worktree in worktrees {
                worktree.make().map_err(|why| anyhow::anyhow!("{why:#}"))?;
            }
        }
        self.forget_recovery(session);
        let before_tokens = summary.context_usage.as_ref().map(|u| u.used);
        let compaction_id = format!("c-{}", self.starts.fetch_add(1, Ordering::Relaxed) + 1);
        let trigger =
            if mode == CompactMode::FreshHandoff { CompactionTrigger::HostHandoff } else { CompactionTrigger::Manual };
        let active = ActiveCompaction {
            id: compaction_id.clone(),
            trigger,
            before_tokens,
            after_tokens: None,
            summary: String::new(),
            status: CompactionStatus::InProgress,
            error: None,
            awaiting_after_tokens: false,
        };
        let agent = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        let choice = self.setup.choice_for(session);
        let hops = self.store().hops(session)?;
        let taken = Taken { agent: &agent, choice: &choice, hops };
        let queued_id = queued.as_ref().map(|q| q.id);
        let Some((timed, event)) = self.store().begin_compact(session, &active.item(), COMPACTING, taken, queued_id)?
        else {
            bail!("It is working: compact once it is done, or stop it first.");
        };
        // A compaction answers nothing: the turn after it does.
        self.store().owe_steers(session)?;
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        let turn = self.store().turn(session)?;
        let chosen = self.chosen(session, &agent)?;
        let ask = Ask::Compact { turn, compaction_id, instructions, mode, chosen };
        if let Err(why) = self.hand(session, turn, ask, None) {
            let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            return Err(why);
        }
        if let Some(live) = self.live().get_mut(session) {
            live.compaction = Some(active);
        }
        Ok(turn)
    }

    pub(super) fn handle_usage(&self, session: &SessionId, report: &agent::UsageReport) -> Result<()> {
        let event = {
            let mut store = self.store();
            let kept = store.summary(session)?.and_then(|summary| summary.context_usage);
            store.keep_context_usage(session, report.over(kept).as_ref())?
        };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        let Some(used) = report.used else { return Ok(()) };
        let (backfilled, warning) = {
            let mut live = self.live();
            match live.get_mut(session) {
                Some(live) => {
                    let turn = live.turn;
                    if let Some(comp) = live.compaction.as_mut()
                        && comp.awaiting_after_tokens
                    {
                        comp.after_tokens = Some(used);
                        comp.awaiting_after_tokens = false;
                        let item = comp.item();
                        let warn = live.compaction_guard.record_completed(
                            turn,
                            comp.trigger,
                            comp.before_tokens,
                            comp.after_tokens,
                        );
                        (Some(item), warn)
                    } else {
                        (None, None)
                    }
                }
                None => (None, None),
            }
        };
        if let Some(item) = backfilled {
            self.record(session, item, None)?;
        }
        if let Some(note) = warning {
            self.moment(session, note);
        }
        Ok(())
    }

    pub(super) fn handle_compaction(&self, session: &SessionId, event: agent::CompactionEvent) -> Result<()> {
        let current_used = self.store().summary(session)?.and_then(|s| s.context_usage).map(|u| u.used);
        let (item, says, completed, warning) = {
            let mut live = self.live();
            let existing = live.get(session).and_then(|l| l.compaction.clone()).filter(|c| c.id == event.id);
            let before_tokens = existing.as_ref().and_then(|c| c.before_tokens).or(current_used);
            let mut updated = match event.status {
                CompactionStatus::InProgress => ActiveCompaction {
                    id: event.id,
                    trigger: event.trigger,
                    before_tokens,
                    after_tokens: None,
                    summary: String::new(),
                    status: CompactionStatus::InProgress,
                    error: None,
                    awaiting_after_tokens: false,
                },
                CompactionStatus::Completed => {
                    // If a post-compaction `usage_update` already dropped `current_used` below
                    // `before_tokens`, capture it now; otherwise backfill on the next `usage_update`.
                    let already_updated = match (before_tokens, current_used) {
                        (Some(before), Some(now)) if now != before => Some(now),
                        _ => None,
                    };
                    ActiveCompaction {
                        id: event.id,
                        trigger: event.trigger,
                        before_tokens,
                        after_tokens: already_updated,
                        summary: event.summary,
                        status: CompactionStatus::Completed,
                        error: None,
                        awaiting_after_tokens: already_updated.is_none(),
                    }
                }
                CompactionStatus::Failed | CompactionStatus::Cancelled | CompactionStatus::Unknown => {
                    ActiveCompaction {
                        id: event.id,
                        trigger: event.trigger,
                        before_tokens,
                        after_tokens: None,
                        summary: String::new(),
                        status: event.status,
                        error: event.error,
                        awaiting_after_tokens: false,
                    }
                }
            };
            let item = updated.item();
            let says = updated.says();
            let completed = updated.status == CompactionStatus::Completed;
            let mut warning = None;
            if let Some(live) = live.get_mut(session) {
                if completed && updated.after_tokens.is_some() {
                    warning = live.compaction_guard.record_completed(
                        live.turn,
                        updated.trigger,
                        updated.before_tokens,
                        updated.after_tokens,
                    );
                }
                if matches!(updated.status, CompactionStatus::Failed | CompactionStatus::Cancelled) {
                    // Keep the final status briefly for `handle_compaction_done`, without awaiting tokens.
                    updated.awaiting_after_tokens = false;
                }
                live.compaction = Some(updated);
            }
            (item, says, completed, warning)
        };
        if completed {
            let _ = self.clear_points(session);
        }
        let show_says =
            matches!(item, Item::Compacted { status: CompactionStatus::InProgress | CompactionStatus::Failed, .. });
        self.plugin_compacted(session, &item);
        let outcome = self.record(session, item, show_says.then_some(says.as_str()));
        if let Some(note) = warning {
            self.moment(session, note);
        }
        outcome
    }

    pub(super) fn handle_compaction_done(self: &Arc<Self>, session: &SessionId, handoff: bool) -> Result<()> {
        let says = self
            .live()
            .get(session)
            .and_then(|live| live.compaction.as_ref())
            .map(ActiveCompaction::says)
            .unwrap_or_else(|| "Compacted context".to_owned());
        if handoff {
            if let Some(event) = self.store().clear_agent_session(session)? {
                self.tell(Change::Shell(event));
            }
            // Drop the live ACP runner so the next turn starts a fresh ACP session seeded with
            // the structured compaction summary from `recap::told`.
            drop(self.live().remove(session));
        }
        self.asking.end(session, SessionState::Done, &says).and_then(|ended| match ended {
            Ended::Asks => Ok(()),
            Ended::Now | Ended::Before => self.release(session).map(drop),
        })
    }

    /// Invalidates all prior rewind/fork `Point`s in `session` after compaction or agent switch.
    pub(super) fn clear_points(&self, session: &SessionId) -> Result<()> {
        let gone = Point { cursor: String::new(), fork: false, rewind: false };
        let updates: Vec<(u64, Point)> = self
            .store()
            .items_after(session, None)?
            .into_iter()
            .filter_map(|timed| match timed.item {
                Item::Point { of, point } if point.fork || point.rewind => Some((of, gone.clone())),
                _ => None,
            })
            .collect();
        if !updates.is_empty()
            && let Some((marked, event)) = self.store().mark_points(session, &updates)?
        {
            for timed in marked {
                self.tell(Change::Item { session: session.clone(), timed });
            }
            self.tell(Change::Shell(event));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_and_focused_compact_slash_commands() {
        assert_eq!(parse_compact_slash("/compact"), Some(None));
        assert_eq!(parse_compact_slash("  /COMPACT  "), Some(None));
        assert_eq!(parse_compact_slash("/compact keep auth diff"), Some(Some("keep auth diff".into())));
        assert_eq!(parse_compact_slash("/compact\nkeep errors"), Some(Some("keep errors".into())));
        assert_eq!(parse_compact_slash("/compaction"), None);
        assert_eq!(parse_compact_slash("/compact-all"), None);
        assert_eq!(parse_compact_slash("please /compact this"), None);
    }

    #[test]
    fn active_compaction_formats_token_delta_and_failures() {
        let done = ActiveCompaction {
            id: "c1".into(),
            trigger: CompactionTrigger::Manual,
            before_tokens: Some(168_400),
            after_tokens: Some(31_200),
            summary: "Kept auth work.".into(),
            status: CompactionStatus::Completed,
            error: None,
            awaiting_after_tokens: false,
        };
        assert_eq!(done.says(), "Compacted \u{00b7} 168k \u{2192} 31k");
        let failed =
            ActiveCompaction { status: CompactionStatus::Failed, error: Some("Not enough messages.".into()), ..done };
        assert_eq!(failed.says(), "Compaction failed: Not enough messages.");
    }

    #[test]
    fn compaction_guard_detects_ineffective_auto_compaction_and_enforces_cooldown() {
        assert_eq!(CompactionGuard::assess_reduction(Some(100_000), Some(80_000)), Some(true));
        assert_eq!(CompactionGuard::assess_reduction(Some(100_000), Some(85_000)), Some(true));
        assert_eq!(CompactionGuard::assess_reduction(Some(100_000), Some(90_000)), Some(false));
        assert_eq!(CompactionGuard::assess_reduction(Some(100_000), Some(110_000)), Some(false));
        assert_eq!(CompactionGuard::assess_reduction(None, Some(50_000)), None);

        let mut guard = CompactionGuard::default();
        assert!(!guard.should_skip_auto(2));
        assert_eq!(
            guard.record_completed(2, CompactionTrigger::Auto, Some(180_000), Some(40_000)),
            None,
            "effective compaction stays quiet"
        );
        assert!(guard.should_skip_auto(2), "cooldown blocks immediate repeat on same turn");
        assert!(guard.should_skip_auto(3), "cooldown blocks immediate repeat on next turn");
        assert!(!guard.should_skip_auto(4), "cooldown expires after progress");

        let warn = guard.record_completed(4, CompactionTrigger::Auto, Some(180_000), Some(170_000));
        assert_eq!(warn, Some(INEFFECTIVE_COMPACTION_NOTE));
        assert_eq!(guard.ineffective_streak, 1);
        assert!(guard.should_skip_auto(10), "ineffective streak suppresses automatic loops");

        // An effective manual/handoff compaction resets the ineffective streak.
        assert_eq!(guard.record_completed(10, CompactionTrigger::HostHandoff, Some(170_000), Some(30_000)), None);
        assert_eq!(guard.ineffective_streak, 0);
    }
}
