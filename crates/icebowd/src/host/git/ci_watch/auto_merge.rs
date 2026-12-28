//! Merging a watched pull request by itself once its checks pass, as the person agreed to: at one
//! commit, once, and given up at the first thing they did not agree to.

use std::{
    path::{Path, PathBuf},
    sync::MutexGuard,
    time::Instant,
};

use anyhow::Context;
use icebow_proto::{AutoMerge, AutoMergeStop, ForgeKind, MergeMethod, notice};

use super::*;

/// How long checks must stay passed before the merge. A workflow's later jobs are only listed once
/// the ones they wait for are done, so for a moment what is listed can look finished.
pub(super) const SETTLE: Duration = Duration::from_secs(10);

/// How long to wait for the first check to show up. Where none does, none is to be waited for.
pub(super) const FIRST_CHECK: Duration = Duration::from_secs(10 * 60);

/// A pull request to merge, and the commit it must still be at.
pub(in crate::host) struct Merge {
    pub folder: PathBuf,
    pub number: u64,
    pub head_sha: String,
    pub method: MergeMethod,
    /// The title of the commit it makes; the code host's own when empty.
    pub title: String,
}

/// How far a session's agreed merge has come since the host started.
pub(super) enum Progress {
    /// No check has shown up since then.
    Unstarted {
        since: Instant,
    },
    /// These many checks passed, and none was left, since then.
    Passed {
        checks: usize,
        since: Instant,
    },
    Merging,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// No checks at all are checks that have not started.
    Unstarted,
    Wait,
    Passed,
    Stop(AutoMergeStop),
}

fn judge(agreed: &AutoMerge, forge: ForgeKind, snap: &PrSnapshot) -> Verdict {
    if snap.head_sha.is_empty() {
        return Verdict::Wait;
    }
    if !same_commit(&agreed.head_sha, &snap.head_sha) {
        return Verdict::Stop(AutoMergeStop::NewCommit { head_sha: snap.head_sha.clone() });
    }
    let passed = |c: &icebow_proto::CheckItem| matches!(c.conclusion.as_str(), "success" | "neutral" | "skipped");
    let failed: Vec<String> = snap
        .checks
        .iter()
        .filter(|c| c.status == "completed" && !c.awaiting_approval && !c.conclusion.is_empty() && !passed(c))
        .map(|c| c.name.clone())
        .collect();
    if !failed.is_empty() {
        return Verdict::Stop(AutoMergeStop::ChecksFailed { checks: failed });
    }
    if snap.mergeable == Mergeability::Conflicting {
        return Verdict::Stop(AutoMergeStop::Conflicts { base: snap.base_branch.clone() });
    }
    if snap.review_decision == ReviewDecision::ChangesRequested {
        return Verdict::Stop(AutoMergeStop::ChangesRequested);
    }
    if snap.checks_unread {
        let why = "it has more checks than Icebow can read, so merge it by hand".to_owned();
        return Verdict::Stop(AutoMergeStop::Refused { why });
    }
    if snap.checks.is_empty() {
        return Verdict::Unstarted;
    }
    let all_passed = snap.checks.iter().all(|c| c.status == "completed" && passed(c));
    let reviewed = snap.review_decision != ReviewDecision::ReviewRequired;
    // Where conflicts are never told beforehand, the merge itself is refused over them.
    let untold = matches!(forge, ForgeKind::Bitbucket | ForgeKind::Plugin) && snap.mergeable == Mergeability::Unknown;
    let mergeable = untold || snap.mergeable == Mergeability::Mergeable;
    if all_passed && reviewed && mergeable { Verdict::Passed } else { Verdict::Wait }
}

impl CiWatch {
    /// Locked after the store when both are held.
    fn auto_merges(&self) -> MutexGuard<'_, HashMap<SessionId, Progress>> {
        self.auto_merges.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether checks just passed somewhere, and are looked at again soon to merge.
    pub(super) fn auto_merge_is_near(&self) -> bool {
        self.auto_merges().values().any(|progress| matches!(progress, Progress::Passed { .. }))
    }

    /// Merges `session`'s pull request `number` of the repository in `folder` once its checks pass.
    pub(in crate::host) fn set_auto_merge(
        &self,
        session: &SessionId,
        folder: &Path,
        number: u64,
        agreed: AutoMerge,
    ) -> Result<()> {
        if agreed.head_sha.trim().is_empty() {
            bail!("Merging a pull request requires expected_head_sha.");
        }
        let remote = self.forge.detect_remote(folder).context("This project has no code host.")?;
        let (_, _, links) = self.known_of(session);
        let link = links.into_iter().find(|l| {
            l.kind == GitHubKind::PullRequest && l.number == number && same_remote(&remote_of(&self.forge, l), &remote)
        });
        let link = link.with_context(|| format!("PR #{number} is not linked to this session."))?;
        let is_this = |rec: &PrWatchRecord| rec.state.number == number && same_remote(&rec.remote(), &remote);
        let watched = self.store().pr_watch(session)?;
        if !watched.as_ref().is_some_and(is_this) {
            let auto_wake = watched.map(|rec| rec.state.auto_wake);
            self.link_pr_for_session(session, &link, Some(folder), auto_wake);
        }
        let event = {
            let mut store = self.store();
            let mut rec = store.pr_watch(session)?.with_context(|| format!("PR #{number} is not open."))?;
            if !is_this(&rec) {
                bail!("PR #{} already waits to merge in this session. Cancel that first.", rec.state.number);
            }
            let mut merges = self.auto_merges();
            if matches!(merges.get(session), Some(Progress::Merging)) {
                bail!("PR #{number} is merging now.");
            }
            merges.remove(session);
            rec.state.auto_merge = Some(agreed);
            rec.state.auto_merge_stopped = None;
            rec.state.pending_offer.take_if(|offer| matches!(offer, PrOffer::ReadyToMerge { .. }));
            rec.merge_folder = folder.to_path_buf();
            store.save_pr_watch(session, Some(&rec), None)?
        };
        self.tell(Change::Shell(event));
        self.nudge_pr_watch();
        Ok(())
    }

    pub(in crate::host) fn cancel_auto_merge(&self, session: &SessionId, number: u64) -> Result<()> {
        let event = {
            let mut store = self.store();
            let Some(mut rec) = store.pr_watch(session)?.filter(|rec| rec.state.number == number) else {
                return Ok(());
            };
            let mut merges = self.auto_merges();
            if matches!(merges.get(session), Some(Progress::Merging)) {
                bail!("PR #{number} is merging now.");
            }
            merges.remove(session);
            if rec.state.auto_merge.take().is_none() {
                return Ok(());
            }
            store.save_pr_watch(session, Some(&rec), None)?
        };
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// The open pull request `session` still waits to merge, if any: its watch stays on that one.
    pub(super) fn awaits_merge(store: &Store, session: &SessionId) -> Option<u64> {
        let summary = store.summary(session).ok()??;
        let number = summary.pr_watch.filter(|watch| watch.auto_merge.is_some())?.number;
        let open = |l: &GitHubLink| {
            l.kind == GitHubKind::PullRequest && l.number == number && l.state.eq_ignore_ascii_case("open")
        };
        summary.links.iter().any(open).then_some(number)
    }

    /// Takes `session`'s agreed merge as far as `snap`, polled at `now`, lets it go. What it gives
    /// back is to be merged, and [`Self::auto_merge_ended`] told how that went.
    pub(super) fn auto_merge_step(&self, session: &SessionId, snap: &PrSnapshot, now: Instant) -> Option<Merge> {
        let event = {
            let mut store = self.store();
            let mut rec = store.pr_watch(session).ok().flatten().filter(|rec| rec.state.number == snap.number)?;
            let mut merges = self.auto_merges();
            let Some(agreed) = rec.state.auto_merge.clone() else {
                merges.remove(session);
                return None;
            };
            if matches!(merges.get(session), Some(Progress::Merging)) {
                return None;
            }
            match judge(&agreed, rec.state.forge, snap) {
                Verdict::Unstarted => {
                    let since = match merges.get(session) {
                        Some(Progress::Unstarted { since }) => *since,
                        _ => now,
                    };
                    if now.saturating_duration_since(since) < FIRST_CHECK {
                        merges.insert(session.clone(), Progress::Unstarted { since });
                        return None;
                    }
                    merges.remove(session);
                    let why =
                        format!("no check started in {} minutes, so merge it by hand", FIRST_CHECK.as_secs() / 60);
                    give_up(&mut store, session, &mut rec, AutoMergeStop::Refused { why })
                }
                Verdict::Wait => {
                    merges.remove(session);
                    return None;
                }
                Verdict::Passed => {
                    let settled = match merges.get(session) {
                        Some(Progress::Passed { checks, since }) if *checks == snap.checks.len() => {
                            now.saturating_duration_since(*since) >= SETTLE
                        }
                        _ => {
                            merges.insert(session.clone(), Progress::Passed { checks: snap.checks.len(), since: now });
                            false
                        }
                    };
                    if !settled {
                        return None;
                    }
                    merges.insert(session.clone(), Progress::Merging);
                    return Some(Merge {
                        folder: rec.merge_folder,
                        number: snap.number,
                        head_sha: agreed.head_sha,
                        method: agreed.method,
                        title: agreed.title,
                    });
                }
                Verdict::Stop(why) => {
                    merges.remove(session);
                    give_up(&mut store, session, &mut rec, why)
                }
            }
        };
        self.told(event);
        None
    }

    /// Hears how the merge [`Self::auto_merge_step`] asked for went.
    pub(in crate::host) fn auto_merge_ended(&self, session: &SessionId, number: u64, went: Result<()>) {
        let event = {
            let mut store = self.store();
            self.auto_merges().remove(session);
            let rec = store.pr_watch(session).ok().flatten();
            let Some(mut rec) = rec.filter(|rec| rec.state.number == number && rec.state.auto_merge.is_some()) else {
                return;
            };
            match went {
                Ok(()) => {
                    rec.state.auto_merge = None;
                    store.save_pr_watch(session, Some(&rec), None)
                }
                Err(why) => give_up(&mut store, session, &mut rec, AutoMergeStop::Refused { why: format!("{why:#}") }),
            }
        };
        self.told(event);
        self.nudge_pr_watch();
    }

    fn told(&self, event: Result<icebow_proto::Event>) {
        match event {
            Ok(event) => self.tell(Change::Shell(event)),
            Err(why) => crate::host_log!("how an auto-merge stands was not kept: {why:#}"),
        }
    }
}

fn give_up(
    store: &mut Store,
    session: &SessionId,
    rec: &mut PrWatchRecord,
    why: AutoMergeStop,
) -> Result<icebow_proto::Event> {
    let says = format!("Auto-merge of PR #{} cancelled: {}", rec.state.number, notice::why_stopped(&why));
    let next = if matches!(why, AutoMergeStop::ChecksFailed { .. }) { ci::FIX } else { "Open PR" };
    rec.state.auto_merge = None;
    rec.state.auto_merge_stopped = Some(why);
    store.save_pr_watch(session, Some(rec), Some(Failed { says: &says, next }))
}
