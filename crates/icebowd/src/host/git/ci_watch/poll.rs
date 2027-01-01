//! The looks at watched pull requests, one after another for as long as any is watched, and what
//! follows from each.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use icebow_proto::{CiState, ForgeRemote, GitHubKind, Mergeability, PrOffer, SessionId, SessionState};

use super::{
    CiHook, CiWatch,
    auto_merge::{self, Merge},
    evaluate::*,
    now_ms,
};
use crate::{
    files::{
        ci,
        forge::{ForgeCtx, ForgeProvider, same_remote},
        github::{PrRemark, PrSnapshot, same_commit},
    },
    host::{
        git::pr_links::{remote_of, resolve_repo_folder},
        shared::Change,
    },
    store::{Failed, PrWatchRecord},
};

const PR_POLL_UNKNOWN: Duration = Duration::from_secs(3);

const PR_UNKNOWN_FAST_RETRIES: u8 = 3;

const PR_POLL_ACTIVE: Duration = Duration::from_secs(30);

const PR_POLL_QUIET: Duration = Duration::from_secs(60);

const PR_POLL_STARVED: Duration = Duration::from_secs(5 * 60);

const ACTIVE_WINDOW_MS: u64 = 60 * 60 * 1000;

impl CiWatch {
    pub(in crate::host) fn watch(
        self: &Arc<Self>,
        on_wake: impl Fn(SessionId, String) + Send + Sync + 'static,
        on_merged: impl Fn(SessionId) + Send + Sync + 'static,
        on_ci_hook: impl Fn(CiHook) + Send + Sync + 'static,
        on_due: impl Fn(SessionId, Merge) + Send + Sync + 'static,
    ) {
        let on_ci_hook: Arc<dyn Fn(CiHook) + Send + Sync> = Arc::new(on_ci_hook);
        let _ = self.on_hook.set(on_ci_hook.clone());
        let watching = self.store().watching_ci().unwrap_or_default();
        for (session, watched, folder) in watching {
            self.follow(session, ci::Watch::new(watched, folder));
        }
        let host = Arc::downgrade(self);
        let wake = Arc::clone(&self.wake);
        let mut heard = self.shared.listen();
        tokio::spawn(async move {
            let mut unknown_polls: HashMap<SessionId, (String, u8)> = HashMap::new();
            loop {
                let Some(watch) = host.upgrade() else { return };
                let active = if crate::host::setup::github_enabled(&watch.shared) {
                    watch.store().active_pr_watches().unwrap_or_default()
                } else {
                    Vec::new()
                };
                if active.is_empty() {
                    unknown_polls.clear();
                    drop(watch);
                    loop {
                        tokio::select! {
                            () = wake.notified() => break,
                            res = heard.recv() => match res {
                                Ok(Change::Settings) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                                Ok(_) => {}
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                            }
                        }
                    }
                    continue;
                }
                let mut starved = false;
                let mut unmetered = false;
                let mut any_fresh = false;
                let mut any_unknown = false;
                let now = now_ms();
                unknown_polls.retain(|sid, _| active.iter().any(|(a, _)| a == sid));
                for (session, record) in active {
                    if now.saturating_sub(record.since_ms) < ACTIVE_WINDOW_MS {
                        any_fresh = true;
                    }
                    let run_dir = if record.folder.is_dir() { record.folder.as_path() } else { watch.shared.home() };
                    let forge = &watch.forge;
                    let remote = record.remote();
                    // Only GitHub is metered here; what is watched elsewhere goes on while it recovers.
                    if remote.kind.is_github() {
                        if let Some(q) = forge.check_quota(watch.shared.home(), run_dir).await
                            && q.starved()
                        {
                            starved = true;
                            continue;
                        }
                    } else {
                        unmetered = true;
                    }
                    let ctx = ForgeCtx::at(run_dir, &remote);
                    let Some(snap) = forge.pr_watch_snapshot(ctx, record.state.number).await else { continue };
                    let open = !snap.state.eq_ignore_ascii_case("MERGED") && !snap.state.eq_ignore_ascii_case("CLOSED");
                    if open && snap.mergeable == Mergeability::Unknown {
                        let entry = unknown_polls.entry(session.clone()).or_insert_with(|| (snap.head_sha.clone(), 0));
                        if entry.0 != snap.head_sha {
                            *entry = (snap.head_sha.clone(), 0);
                        }
                        if entry.1 < PR_UNKNOWN_FAST_RETRIES {
                            entry.1 += 1;
                            any_unknown = true;
                        }
                    } else {
                        unknown_polls.remove(&session);
                    }
                    // Re-read the latest stored record after the network `.await` so any concurrent
                    // offer dismissal, `auto_wake` toggle, or PR switch is never overwritten.
                    let Some(fresh) =
                        watch.store().pr_watch(&session).ok().flatten().filter(|cur| {
                            cur.state.number == record.state.number && same_remote(&cur.remote(), &remote)
                        })
                    else {
                        continue;
                    };
                    watch.apply_pr_snapshot(&session, &fresh, &snap, &on_wake, &on_merged, &|hook| on_ci_hook(hook));
                    if let Some(due) = watch.auto_merge_step(&session, &snap, Instant::now()) {
                        on_due(session, due);
                    }
                }
                let sleep_for = if starved && !unmetered {
                    PR_POLL_STARVED
                } else if any_unknown {
                    PR_POLL_UNKNOWN
                } else if watch.auto_merge_is_near() {
                    auto_merge::SETTLE
                } else if any_fresh {
                    PR_POLL_ACTIVE
                } else {
                    PR_POLL_QUIET
                };
                drop(watch);
                tokio::select! {
                    () = tokio::time::sleep(sleep_for) => {}
                    () = wake.notified() => {}
                }
            }
        });
    }

    pub(super) fn apply_pr_snapshot(
        &self,
        session: &SessionId,
        previous: &PrWatchRecord,
        snap: &PrSnapshot,
        on_wake: &impl Fn(SessionId, String),
        on_merged: &impl Fn(SessionId),
        on_ci_hook: &impl Fn(CiHook),
    ) {
        let (mut next, mut events) = evaluate_pr_watch(previous, snap);
        if previous.state.auto_merge.is_some() {
            events.retain(|event| !matches!(event, PrWatchEvent::ReadyToMerge { .. }));
        }
        let remote = previous.remote();
        if events.iter().any(|e| matches!(e, PrWatchEvent::Merged)) {
            let matching_ci =
                self.store().ci(session).ok().flatten().is_some_and(|ci| self.ci_is_of(&ci, snap.number, &remote));
            if matching_ci {
                self.following().remove(session);
                match self.store().ci_landed(session) {
                    Ok(Some(event)) => self.tell(Change::Shell(event)),
                    Ok(None) => {}
                    Err(why) => crate::host_log!("the merged pull request's checks were not let go: {why:#}"),
                }
            }
            let head_opt = (!snap.head_sha.is_empty()).then_some(snap.head_sha.as_str());
            let (linked_sessions, link_events) = self
                .store()
                .update_github_link_state(&remote, GitHubKind::PullRequest, snap.number, "merged", head_opt)
                .unwrap_or_default();
            for ev in link_events {
                self.tell(Change::Shell(ev));
            }
            let cleared = self.store().save_pr_watch(session, None, None);
            if let Ok(ev) = cleared {
                self.tell(Change::Shell(ev));
            }
            self.handoff_pr_watch(session, &remote, snap.number);
            on_ci_hook(CiHook::PrMerged { session: session.clone(), pr: snap.number, head_sha: snap.head_sha.clone() });
            if linked_sessions.contains(session) || self.store().open_pull_links(session).is_empty() {
                on_merged(session.clone());
            }
            for other in linked_sessions {
                if other != *session {
                    self.landed(&other);
                    on_merged(other);
                }
            }
            return;
        }
        if events.iter().any(|e| matches!(e, PrWatchEvent::Closed)) {
            // Read the badge on its own line: a guard taken in an `if let` scrutinee lives through
            // the body, and `heard` takes the store again, which hangs the whole host.
            let ci = self.store().ci(session);
            if let Ok(Some(ci)) = ci
                && ci.state == CiState::Running
                && self.ci_is_of(&ci, snap.number, &remote)
            {
                self.following().remove(session);
                self.heard(session, &ci.commit, None);
            }
            let (_, link_events) = self
                .store()
                .update_github_link_state(&remote, GitHubKind::PullRequest, snap.number, "closed", None)
                .unwrap_or_default();
            for ev in link_events {
                self.tell(Change::Shell(ev));
            }
            let cleared = self.store().save_pr_watch(session, None, None);
            if let Ok(ev) = cleared {
                self.tell(Change::Shell(ev));
            }
            self.handoff_pr_watch(session, &remote, snap.number);
            on_ci_hook(CiHook::PrClosed { session: session.clone(), pr: snap.number });
            return;
        }

        // Clear stale CI from an older commit when the PR head moved outside an Icebow turn, or
        // settle a `Running` CI badge once PR Watch sees all checks on that head have finished.
        let mut reconciled_passed = false;
        let ci = self.store().ci(session);
        if let Ok(Some(ci)) = ci
            && ci.state != CiState::Merged
            && self.ci_is_of(&ci, snap.number, &remote)
        {
            if !previous.state.head_sha.is_empty()
                && !snap.head_sha.is_empty()
                && !same_commit(&previous.state.head_sha, &snap.head_sha)
                && !same_commit(&ci.commit, &snap.head_sha)
            {
                self.heard(session, &ci.commit, None);
            } else if let Some(reconciled) = reconcile_running_ci(&ci, snap) {
                reconciled_passed = reconciled.as_ref().is_some_and(|r| r.state == CiState::Passed);
                let heard = self.store().ci_heard(session, &ci.commit, reconciled.as_ref(), None);
                if let Ok(Some(ev)) = heard {
                    self.tell(Change::Shell(ev));
                }
            }
        }

        // Clear any stale conflict offer card from before conflicts became auto-resolved.
        if matches!(next.state.pending_offer, Some(PrOffer::ResolveConflicts { .. })) {
            next.state.pending_offer = None;
        }

        let summary = self.store().summary(session).ok().flatten();
        let archived = summary.as_ref().is_some_and(|s| s.archived);
        let session_state = summary.as_ref().map(|s| s.state);
        let idle = !archived && session_state == Some(SessionState::Done);
        let stopped = !archived && session_state == Some(SessionState::Stopped);

        // Auto-wake by default only on PRs authored by the viewer or created/pushed by this session
        // (unless the user explicitly opted into `auto_wake`), so reviewing someone else's PR never
        // wakes the agent to push fixes or conflict merges onto it.
        let can_auto_wake_pr = next.state.auto_wake || next.created_by_session || snap.authored_by_viewer();
        let ci_fix_limit = if next.state.auto_wake { PR_WATCH_WAKE_LIMIT } else { PR_WATCH_CI_FIX_WAKE_LIMIT };
        let ci_auto_wake_eligible =
            can_auto_wake_pr && !next.fix_ci_dismissed && !next.ci_fix_woken && next.ci_fix_wakes < ci_fix_limit;
        let current_failed = failed_checks(snap);

        let mut wake_events: Vec<PrWatchEvent> = if can_auto_wake_pr {
            events.iter().filter(|e| matches!(e, PrWatchEvent::Conflicting { .. })).cloned().collect()
        } else {
            Vec::new()
        };
        if ci_auto_wake_eligible && let Some((failed, url)) = current_failed.clone() {
            wake_events.push(PrWatchEvent::ChecksFailed { failed, url });
        }
        if next.state.auto_wake {
            for event in &events {
                if let PrWatchEvent::NewComments(remarks) = event {
                    let trusted: Vec<PrRemark> =
                        remarks.iter().filter(|r| r.trusted_for_auto_wake()).cloned().collect();
                    if !trusted.is_empty() {
                        wake_events.push(PrWatchEvent::NewComments(trusted));
                    }
                }
            }
        }
        let mut wake_text = None;
        if let Some((prompt, comment_only)) = auto_wake_prompt(snap.number, &wake_events) {
            let under_limit = !comment_only || next.state.wake_count < PR_WATCH_WAKE_LIMIT;
            if idle && under_limit {
                if comment_only {
                    next.state.wake_count = next.state.wake_count.saturating_add(1);
                }
                if wake_events.iter().any(|e| matches!(e, PrWatchEvent::Conflicting { .. })) {
                    next.conflict_woken = true;
                }
                if wake_events.iter().any(|e| matches!(e, PrWatchEvent::ChecksFailed { .. })) {
                    next.ci_fix_woken = true;
                    next.ci_fix_wakes = next.ci_fix_wakes.saturating_add(1);
                }
                next.state.pending_offer = None;
                // Preserve any simultaneous events that were NOT included in this wake so the
                // next poll can still surface their offer cards (comments, capped Fix CI, approval).
                let woken_ci = wake_events.iter().any(|e| matches!(e, PrWatchEvent::ChecksFailed { .. }));
                let woken_comment_ids: Vec<&str> = wake_events
                    .iter()
                    .filter_map(|e| match e {
                        PrWatchEvent::NewComments(remarks) => Some(remarks.iter().map(|r| r.id.as_str())),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                for event in &events {
                    match event {
                        PrWatchEvent::NewComments(remarks) => {
                            let mut deferred = 0u32;
                            for remark in remarks {
                                if !woken_comment_ids.contains(&remark.id.as_str()) {
                                    next.seen_comment_ids.retain(|id| id != &remark.id);
                                    deferred = deferred.saturating_add(1);
                                }
                            }
                            next.state.unaddressed_comments = next.state.unaddressed_comments.saturating_sub(deferred);
                        }
                        PrWatchEvent::ChecksFailed { failed, .. } if !woken_ci => {
                            next.seen_failed_checks.retain(|name| !failed.contains(name));
                        }
                        PrWatchEvent::ChecksAwaitingApproval { checks, .. } => {
                            next.seen_awaiting_approval.retain(|name| !checks.contains(name));
                        }
                        _ => {}
                    }
                }
                wake_text = Some(prompt);
            }
        }

        // Surface an offer card when not auto-waking (or always for ReadyToMerge / ChecksAwaitingApproval).
        // Suppress Fix CI offer cards while auto-wake will handle this head SHA (waiting for an active
        // turn to finish), while a CI-fix wake turn is still actively running, or once the user has
        // acted on / dismissed Fix CI for this head SHA.
        // If the session is Stopped, or a CI-fix wake ended Done without pushing and checks are still
        // failing on this commit, synthesize the Fix CI offer from currently failing checks so no
        // failure goes silently unreported.
        let suppress_fix_ci_offer =
            next.fix_ci_dismissed || (ci_auto_wake_eligible && !stopped) || (next.ci_fix_woken && !(idle || stopped));
        let mut offer_events: Vec<PrWatchEvent> = events
            .iter()
            .filter(|e| !(suppress_fix_ci_offer && matches!(e, PrWatchEvent::ChecksFailed { .. })))
            .cloned()
            .collect();
        if wake_text.is_none()
            && !suppress_fix_ci_offer
            && (stopped || (next.ci_fix_woken && idle))
            && let Some((failed, url)) = current_failed
        {
            offer_events.retain(|e| !matches!(e, PrWatchEvent::ChecksFailed { .. }));
            offer_events.push(PrWatchEvent::ChecksFailed { failed, url });
        }
        let mut alert_buf: Option<(String, &'static str)> = None;
        if wake_text.is_none()
            && let Some((mut offer, mut says, next_label)) = offer_from_events(snap.number, &offer_events)
        {
            if let (PrOffer::FixCi { failed, url }, Some(PrOffer::FixCi { failed: existing, url: existing_url })) =
                (&mut offer, &next.state.pending_offer)
            {
                let mut merged = existing.clone();
                for name in failed.iter() {
                    if !merged.contains(name) {
                        merged.push(name.clone());
                    }
                }
                if url.is_empty() && !existing_url.is_empty() {
                    *url = existing_url.clone();
                }
                *failed = merged;
                if !failed.is_empty() {
                    says = format!("CI failed on PR #{}: {}", snap.number, failed.join(", "));
                }
            }
            if next.state.pending_offer.as_ref() != Some(&offer) {
                next.state.pending_offer = Some(offer);
                alert_buf = Some((says, next_label));
            }
        } else if let Some(PrWatchEvent::ReadyToMerge { pr, head_sha }) =
            events.iter().find(|e| matches!(e, PrWatchEvent::ReadyToMerge { .. }))
        {
            next.state.pending_offer = Some(PrOffer::ReadyToMerge { pr: *pr, head_sha: head_sha.clone() });
            alert_buf = Some((format!("PR #{pr} is ready to merge"), "Merge PR"));
        }

        if next != *previous {
            let alert = alert_buf.as_ref().map(|(says, next)| Failed { says, next });
            let saved = {
                let mut store = self.store();
                // The person may have set or cancelled a merge since `previous` was read.
                if let Some(now) = store.pr_watch(session).ok().flatten()
                    && now.state.auto_merge != previous.state.auto_merge
                {
                    next.state.auto_merge = now.state.auto_merge;
                    next.state.auto_merge_stopped = now.state.auto_merge_stopped;
                    next.merge_folder = now.merge_folder;
                }
                store.save_pr_watch(session, Some(&next), alert)
            };
            if let Ok(ev) = saved {
                self.tell(Change::Shell(ev));
            }
        }
        if let Some(prompt) = wake_text {
            on_wake(session.clone(), prompt);
        }
        if let Some(PrWatchEvent::ChecksFailed { failed, url }) =
            events.iter().find(|e| matches!(e, PrWatchEvent::ChecksFailed { .. }))
        {
            on_ci_hook(CiHook::Failed {
                session: session.clone(),
                pr: Some(snap.number),
                failed: failed.clone(),
                url: url.clone(),
                head_sha: snap.head_sha.clone(),
            });
        } else if (!previous.green_announced && next.green_announced) || reconciled_passed {
            on_ci_hook(CiHook::Passed {
                session: session.clone(),
                pr: Some(snap.number),
                branch: String::new(),
                head_sha: snap.head_sha.clone(),
            });
        }
    }

    /// If `session` still has another open linked pull request after `finished_pr` of `finished`
    /// merged or closed, shifts PR Watch onto that remaining open pull request.
    pub(super) fn handoff_pr_watch(&self, session: &SessionId, finished: &ForgeRemote, finished_pr: u64) {
        let registry = &self.forge;
        let (folders, projects, links) = self.known_of(session);
        let next = links.into_iter().rev().find(|l| {
            l.kind == GitHubKind::PullRequest
                && l.state.eq_ignore_ascii_case("open")
                && !(l.number == finished_pr && same_remote(&remote_of(registry, l), finished))
        });
        let Some(link) = next else { return };
        let remote = remote_of(registry, &link);
        let folder = resolve_repo_folder(registry, &folders, &[], &projects, &remote);
        if folder.is_some() || !remote.repo.is_empty() {
            self.link_pr_for_session(session, &link, folder.as_deref(), None);
        }
    }
}
