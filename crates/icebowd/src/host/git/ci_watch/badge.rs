//! What the session itself says of the checks of its last push: offered, running, or how they ended.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, bail};
use icebow_proto::{Ci, CiState, ForgeRemote, GitHubKind, GitHubLink, PrOffer, SessionId};

use super::{CiHook, CiWatch, linking::open_pr_link};
use crate::{
    files::{
        self, Branch, BranchPr, ci,
        forge::{ForgeProvider, same_remote},
        github::same_commit,
    },
    host::shared::Change,
    store::Failed,
};

impl CiWatch {
    pub(super) fn pushed(self: &Arc<Self>, session: &SessionId, folder: PathBuf, pushed: files::Pushed) {
        if pushed.trunk {
            return self.keep(session, &ci::offered(CiState::Offered, pushed), &folder);
        }
        let (watch, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let branch = Branch { name: pushed.branch.clone(), head: pushed.commit.clone() };
            let forge = &watch.forge;
            match forge.branch_pr(&folder, &pushed.branch).await {
                Some(BranchPr::Open { pr, head }) => {
                    let link = open_pr_link(pr.number, &pr.url, &head);
                    let pushed_here = !head.is_empty() && same_commit(&head, &pushed.commit);
                    watch.link_pr_for_session_owned(&session, &link, Some(&folder), None, pushed_here);
                    watch.follow_pr(&session, ci::following(&pushed.branch, pr, head), folder)
                }
                Some(ref merged @ BranchPr::Merged { ref pr, ref head }) if branch.merged_in(&folder, merged).await => {
                    if let Some(pr) = pr {
                        let link = GitHubLink {
                            kind: GitHubKind::PullRequest,
                            number: pr.number,
                            url: pr.url.clone(),
                            state: "merged".to_owned(),
                            head_sha: (!head.is_empty()).then(|| head.clone()),
                            ..GitHubLink::default()
                        };
                        watch.link_pr_for_session(&session, &link, Some(&folder), None);
                    }
                }
                Some(_) => watch.keep(&session, &ci::offered(CiState::PrOffered, pushed), &folder),
                None => watch.keep(&session, &ci::offered(CiState::Offered, pushed), &folder),
            }
        });
    }

    /// Once the turn its agent was asked to open a pull request in ends, follows its checks; with
    /// none open, lets it go, as the agent says why.
    pub(super) fn opened(self: &Arc<Self>, session: &SessionId) {
        let pending = self.store().ci_pending(session).ok().flatten();
        let Some((opening, folder)) = pending.filter(|(ci, _)| ci.state == CiState::PrOpening) else { return };
        let (watch, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            match watch.forge.branch_pr(&folder, &opening.branch).await {
                Some(BranchPr::Open { pr, head }) => {
                    let link = open_pr_link(pr.number, &pr.url, &head);
                    let matches_opened = !head.is_empty() && same_commit(&head, &opening.commit);
                    watch.link_pr_for_session_owned(&session, &link, Some(&folder), None, matches_opened);
                    watch.follow_pr(&session, ci::following(&opening.branch, pr, head), folder)
                }
                _ => watch.heard(&session, &opening.commit, None),
            }
        });
    }

    pub(super) fn keep(&self, session: &SessionId, ci: &Ci, folder: &Path) {
        self.following().remove(session);
        match self.store().keep_ci(session, ci, folder) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("what followed the push to {} was not kept: {why:#}", folder.display()),
        }
    }

    /// Quietly watches a pull request commit's checks and only publishes `CiState::Running` once
    /// GitHub reports an actual workflow run, so repos without CI never get stuck showing Running.
    pub(super) fn follow_pr(self: &Arc<Self>, session: &SessionId, followed: Ci, folder: PathBuf) {
        self.following().insert(session.clone(), followed.commit.clone());
        match self.store().clear_stale_ci(session, &followed.commit) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("stale CI before following PR was not cleared: {why:#}"),
        }
        let host = Arc::downgrade(self);
        let session = session.clone();
        let mut watch = ci::Watch::quiet(followed, folder);
        tokio::spawn(async move {
            let mut announced = false;
            while let Some(poll) = watch.next().await {
                let Some(host) = host.upgrade() else { return };
                if host.following().get(&session).map(String::as_str) != Some(watch.commit()) {
                    return;
                }
                let current = host.store().ci(&session).ok().flatten();
                if current.as_ref().is_some_and(|now| now.state == CiState::Merged) {
                    break;
                }
                match poll {
                    ci::Poll::Waiting => {
                        if current.as_ref().is_some_and(|now| now.commit != watch.commit()) {
                            break;
                        }
                    }
                    ci::Poll::Heard(Some(heard)) => {
                        if !announced {
                            if current.as_ref().is_some_and(|now| now.commit != watch.commit()) {
                                break;
                            }
                            announced = true;
                            host.appeared(&session, &heard, watch.folder());
                        } else if current
                            .is_none_or(|now| now.commit != watch.commit() || now.state != CiState::Running)
                        {
                            break;
                        } else {
                            host.heard(&session, watch.commit(), Some(&heard));
                        }
                    }
                    ci::Poll::Heard(None) => {
                        if announced
                            && current.is_some_and(|now| now.commit == watch.commit() && now.state == CiState::Running)
                        {
                            host.heard(&session, watch.commit(), None);
                        }
                        break;
                    }
                }
            }
            if let Some(host) = host.upgrade() {
                let mut following = host.following();
                if following.get(&session).map(String::as_str) == Some(watch.commit()) {
                    following.remove(&session);
                }
            }
        });
    }

    /// The person's answer to the offer to watch the CI of a push to the trunk.
    pub(in crate::host) fn answer(self: &Arc<Self>, session: &SessionId, watch: bool) -> Result<()> {
        self.following().remove(session);
        let (watched, folder, event) = {
            let mut store = self.store();
            let pending = store.ci_pending(session)?;
            let Some((offered, folder)) = pending.filter(|(ci, _)| ci.state == CiState::Offered) else {
                bail!("Watching that CI is no longer offered.")
            };
            let watched = watch.then(|| ci::watching(offered.clone()));
            let event = store.ci_heard(session, &offered.commit, watched.as_ref(), None)?;
            (watched, folder, event)
        };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        if let Some(watched) = watched {
            self.follow(session.clone(), ci::Watch::new(watched, folder));
        }
        Ok(())
    }

    /// The person's answer to the offer to open a pull request: no forgets it; yes has the session
    /// wait for it, and gives the words its agent is asked to open it with.
    pub(in crate::host) fn open_pr(&self, session: &SessionId, open: bool) -> Result<Option<(String, Ci)>> {
        let (offered, opening, event) = {
            let mut store = self.store();
            let pending = store.ci_pending(session)?;
            let Some((offered, _)) = pending.filter(|(ci, _)| ci.state == CiState::PrOffered) else {
                bail!("Opening a pull request is no longer offered.")
            };
            let opening = open.then(|| Ci { state: CiState::PrOpening, ..offered.clone() });
            let event = store.ci_heard(session, &offered.commit, opening.as_ref(), None)?;
            (offered, opening, event)
        };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        Ok(opening.as_ref().map(|opening| (ci::open_pr(opening), offered)))
    }

    pub(in crate::host) fn restore_pr(&self, session: &SessionId, offered: &Ci) {
        self.heard(session, &offered.commit, Some(offered));
    }

    /// Takes back pending offers once the person says something new to the session, and resets
    /// the automatic CI-fix budget. Automated, plugin, and recovery turns leave user offers intact.
    pub(in crate::host) fn pass_over(&self, session: &SessionId, user_turn: bool) {
        if !user_turn {
            return;
        }
        let pending = self.store().ci_pending(session);
        match pending {
            Ok(Some((offered, _))) if offered.state != CiState::PrOpening => self.heard(session, &offered.commit, None),
            Ok(_) => {}
            Err(why) => crate::host_log!("the offer that followed a push was not taken back: {why:#}"),
        }
        let event = {
            let mut store = self.store();
            match store.pr_watch(session) {
                Ok(Some(mut rec)) => {
                    let mut changed = false;
                    if let Some(offer) = rec.state.pending_offer.take() {
                        if matches!(offer, PrOffer::FixCi { .. }) {
                            rec.fix_ci_dismissed = true;
                        }
                        changed = true;
                    }
                    if rec.ci_fix_wakes > 0 {
                        rec.ci_fix_wakes = 0;
                        changed = true;
                    }
                    if changed { store.save_pr_watch(session, Some(&rec), None).ok() } else { None }
                }
                _ => None,
            }
        };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
    }

    /// The session's work landed: the pull request whose checks it followed is merged, and they
    /// are followed no more.
    pub(in crate::host) fn landed(&self, session: &SessionId) {
        self.following().remove(session);
        let landed = self.store().ci_landed(session);
        match landed {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("the merged pull request's checks were not let go: {why:#}"),
        }
        let cleared = {
            let mut store = self.store();
            if store.awaits_merge(session).is_some() {
                return;
            }
            store.save_pr_watch(session, None, None)
        };
        if let Ok(event) = cleared {
            self.tell(Change::Shell(event));
        }
    }

    /// Whether `ci` follows pull request `number` of `remote`.
    pub(super) fn ci_is_of(&self, ci: &Ci, number: u64, remote: &ForgeRemote) -> bool {
        ci.pr.as_ref().is_some_and(|pr| {
            let told = self.forge.parse_item_url_remote(&pr.url);
            pr.number == number && told.is_none_or(|(of, _, _)| same_remote(&of, remote))
        })
    }

    pub(super) fn follow(self: &Arc<Self>, session: SessionId, mut watch: ci::Watch) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(poll) = watch.next().await {
                let Some(host) = host.upgrade() else { return };
                let watched = host.store().ci(&session).ok().flatten();
                if watched.is_none_or(|now| now.commit != watch.commit() || now.state != CiState::Running) {
                    return;
                }
                if let ci::Poll::Heard(heard) = poll {
                    host.heard(&session, watch.commit(), heard.as_ref());
                }
            }
        });
    }

    pub(super) fn emit_ci_state_hook(&self, session: &SessionId, ci: &Ci) {
        match ci.state {
            CiState::Passed => self.emit_hook(CiHook::Passed {
                session: session.clone(),
                pr: ci.pr.as_ref().map(|p| p.number),
                branch: ci.branch.clone(),
                head_sha: ci.commit.clone(),
            }),
            CiState::Failed => self.emit_hook(CiHook::Failed {
                session: session.clone(),
                pr: ci.pr.as_ref().map(|p| p.number),
                failed: ci.failed.clone(),
                url: ci.url.clone(),
                head_sha: ci.commit.clone(),
            }),
            _ => {}
        }
    }

    pub(super) fn appeared(&self, session: &SessionId, heard: &Ci, folder: &Path) {
        let says = (heard.state == CiState::Failed).then(|| ci::says(heard));
        let failed = says.as_deref().map(|says| Failed { says, next: ci::FIX });
        // Drop the `Store` mutex guard before `tell` / `emit_ci_state_hook`, because CI hooks
        // re-acquire `shared.store()` to read session folders/projects and enqueue plugin events.
        let outcome = self.store().ci_appeared(session, heard, folder, failed);
        match outcome {
            Ok(Some(event)) => {
                self.tell(Change::Shell(event));
                self.emit_ci_state_hook(session, heard);
            }
            Ok(None) => {}
            Err(why) => crate::host_log!("what CI said was not kept: {why:#}"),
        }
    }

    pub(super) fn heard(&self, session: &SessionId, commit: &str, heard: Option<&Ci>) {
        let says = heard.filter(|heard| heard.state == CiState::Failed).map(ci::says);
        let failed = says.as_deref().map(|says| Failed { says, next: ci::FIX });
        let outcome = self.store().ci_heard(session, commit, heard, failed);
        match outcome {
            Ok(Some(event)) => {
                self.tell(Change::Shell(event));
                if let Some(ci) = heard {
                    self.emit_ci_state_hook(session, ci);
                }
            }
            Ok(None) => {}
            Err(why) => crate::host_log!("what CI said was not kept: {why:#}"),
        }
    }
}
