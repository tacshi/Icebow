//! What is asked of GitHub and the other forges: lists, pull requests, checks and sign-ins.

use std::ops::ControlFlow;

use anyhow::Result;
use icebow_proto::{AutoMerge, Call, Saying, SessionId};
use serde_json::{Value, json};

use super::By;
use crate::host::{Change, Host, Merge, git};

impl Host {
    pub(super) async fn of_forges(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { screen, .. } = by;
        let sessions = &self.sessions;
        let done = |()| Value::Null;
        let answer: Result<Value> = match call {
            Call::ForgeRepos { host, query, refresh, search_remote, limit } => {
                let repos = self
                    .forge_repos
                    .list(&self.forges, &self.forge, self.shared.home(), &host, &query, refresh, search_remote, limit)
                    .await?;
                Ok(json!({ "repos": repos }))
            }
            Call::WatchCi { session, watch } => self.ci.answer(&session, watch).map(done),
            Call::OpenPr { session, open } => match self.ci.open_pr(&session, open)? {
                Some((text, offered)) => {
                    let sessions_clone = sessions.clone();
                    let target = session.clone();
                    let sent = tokio::task::spawn_blocking(move || {
                        sessions_clone.send(&Saying { text, session: Some(target), ..Saying::default() }, screen)
                    })
                    .await?;
                    match sent {
                        Ok(sent) => Ok(sent.answer()),
                        Err(why) => {
                            self.ci.restore_pr(&session, &offered);
                            Err(why)
                        }
                    }
                }
                None => Ok(Value::Null),
            },
            Call::GitHubList { project, kind, state, query, author, exclude_github } => {
                let list = self.github.list(project.as_ref(), kind, &state, &query, author, exclude_github).await?;
                Ok(json!({ "list": list }))
            }
            Call::GitHubDetail { project, kind, number } => {
                Ok(json!({ "detail": self.github.detail(&project, kind, number).await? }))
            }
            Call::ForgeQuery { session, query } => {
                let folders = self.shared.store().folders(&session)?;
                let told = git::forge::answer(&self.forges, &self.forge, self.shared.home(), &folders, query).await?;
                Ok(json!({ "forge": told }))
            }
            Call::GitHubLink { session, link } => {
                self.reject_if_read_only_role(&session, "link_github_item")?;
                let linked = self.github.link(&session, link).await?;
                if linked.kind == icebow_proto::GitHubKind::PullRequest {
                    let folder = self
                        .github
                        .session_folder_for(&session, &linked.repo)
                        .ok()
                        .or_else(|| (!linked.repo.is_empty()).then(|| self.shared.home().to_path_buf()));
                    if let Some(folder) = folder {
                        self.plugins.emit_hook(
                            "pr.event",
                            Some(&session),
                            json!({
                                "session": session.0,
                                "kind": "opened",
                                "pr": linked.number,
                                "url": linked.url,
                                "head_sha": linked.head_sha,
                            }),
                        );
                        if linked.state.eq_ignore_ascii_case("open") {
                            self.ci.attach_pr_for_session(
                                &session,
                                linked.number,
                                &linked.url,
                                linked.head_sha.as_deref().unwrap_or_default(),
                                &folder,
                                None,
                            );
                        }
                    }
                }
                Ok(json!({ "link": linked }))
            }
            Call::GitHubUnlink { session, kind, number, repo, forge, forge_host } => {
                self.github.unlink(&session, kind, number, repo.as_deref(), forge, forge_host.as_deref()).map(done)
            }
            Call::GitHubMerge { project, number, expected_head_sha, method, title, session } => {
                let folder = self.github.project_folder(&project)?;
                let merge = Merge { folder, number, head_sha: expected_head_sha, method, title };
                self.merge_pull(&merge, session.as_ref()).await?;
                self.in_front();
                let merged = self.github.after(&project, number, &format!("PR #{number} is merged")).await?;
                Ok(json!({ "acted": merged }))
            }
            Call::GitHubAutoMerge { project, session, number, expected_head_sha, method, title } => {
                let folder = self.github.project_folder(&project)?;
                let agreed = AutoMerge { head_sha: expected_head_sha, method, title };
                self.ci.set_auto_merge(&session, &folder, number, agreed).map(done)
            }
            Call::GitHubCancelAutoMerge { session, number } => self.ci.cancel_auto_merge(&session, number).map(done),
            Call::GitHubDeleteBranch { project, number } => {
                self.github.delete_branch(&project, number).await?;
                let left = self.github.after(&project, number, &format!("PR #{number}'s branch is deleted")).await?;
                Ok(json!({ "acted": left }))
            }
            Call::GitHubRevert { project, number } => {
                let reverting = self.github.revert(&project, number).await?;
                let opened = format!("PR #{reverting} is opened to revert it");
                Ok(json!({ "acted": self.github.after(&project, reverting, &opened).await? }))
            }
            Call::GitHubComment { project, kind, number, body } => {
                let updated = self.github.comment(&project, kind, number, &body).await?;
                Ok(json!({ "acted": updated }))
            }
            Call::GitHubCheckLog { project, commit, check, url, tail_lines } => {
                let log = self.github.check_log(&project, &commit, &check, &url, tail_lines).await?;
                Ok(json!({ "check_log": { "commit": commit, "check": check, "url": url, "log": log } }))
            }
            Call::GitHubPullFiles { project, number, head } => {
                let (repo, files) = self.github.pull_files(&project, number, &head).await?;
                Ok(json!({ "pull_files": { "repo": repo, "number": number, "head": head, "files": files } }))
            }
            Call::GitHubReview { project, number, verdict, body, expected_head_sha, session } => {
                let folder = self.github.project_folder(&project)?;
                let sha = self
                    .github
                    .review_in(&folder, number, verdict, &body, expected_head_sha.as_deref(), session.as_ref())
                    .await?;
                // The review stands even if how the pull request is now is not told.
                let reviewed = self.github.after(&project, number, "The review is submitted").await.ok();
                Ok(json!({ "head_sha": sha, "acted": reviewed }))
            }
            Call::GitHubWatchPr { session, number, auto_wake, watch } => {
                self.reject_if_read_only_role(&session, "watch_pull_request")?;
                self.ci.configure_pr_watch(&session, number, auto_wake, watch).map(done)
            }
            Call::GitHubDismissOffer { session } => self.ci.dismiss_pr_offer(&session).map(done),
            Call::GitHubCiLogs { session, check, tail_lines } => {
                let logs = self.github.ci_logs(&session, check.as_deref(), tail_lines).await?;
                Ok(json!({ "told": logs }))
            }
            Call::GitHubRequestApproval { session, approval, wait } => {
                self.reject_if_read_only_role(&session, "request_github_approval")?;
                let told = self.github.request_approval(&self.sessions, &self.ci, &session, approval, wait).await?;
                Ok(json!({ "told": told }))
            }
            Call::SetForgeConnection { kind, host, token, account } => {
                let connectors = self.forges.set(kind, &host, token.as_deref(), account.as_deref())?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "forge_connections": connectors }))
            }
            Call::VerifyForgeConnection { kind, host, token } => {
                let account = self.forges.verify_connection(kind, &host, token.as_deref()).await?;
                Ok(json!({ "account": account }))
            }
            Call::ProbeForgeCli {} | Call::ForgeCliLogout { .. } => {
                if let Call::ForgeCliLogout { kind } = call {
                    self.forges.cli_logout(kind).await?;
                    self.forge_repos.invalidate();
                }
                let clis = self.forges.probe_cli().await;
                for cli in &clis {
                    self.setup.note_github(cli);
                }
                Ok(json!({ "clis": clis }))
            }
            Call::ImportForgeCli { kind, host } => {
                let (connectors, account) = self.forges.import_cli(kind, &host).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "forge_connections": connectors, "account": account }))
            }
            Call::StartForgeCliLogin { kind } => {
                let (code, url) = self.forges.start_cli_login(kind).await?;
                Ok(json!({ "code": code, "url": url }))
            }
            Call::RemoveForgeConnection { kind, host } => {
                let connectors = self.forges.remove(kind, &host)?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "forge_connections": connectors }))
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }

    /// Merges a pull request, then settles and tidies the sessions whose work that lands, `session`
    /// among them when it has no other left open.
    pub(in crate::host) async fn merge_pull(&self, merge: &Merge, session: Option<&SessionId>) -> Result<()> {
        let (merged_sha, mut to_settle) = self.github.merge_in(merge).await?;
        let Merge { folder, number, head_sha, .. } = merge;
        if let Some(s) = session
            && !to_settle.contains(s)
            && self.shared.store().open_pull_links(s).is_empty()
        {
            to_settle.push(s.clone());
        }
        let hook_sha = if merged_sha.is_empty() { head_sha } else { &merged_sha };
        for s in &to_settle {
            self.ci.landed(s);
            self.plugins.emit_hook(
                "pr.event",
                Some(s),
                json!({
                    "session": s.0,
                    "kind": "merged",
                    "pr": number,
                    "head_sha": hook_sha,
                }),
            );
        }
        if !to_settle.is_empty() {
            self.sessions.settle_and_tidy(&to_settle).await;
        } else {
            let (folder, busy) = (folder.clone(), self.sessions.busy_paths());
            tokio::spawn(async move {
                crate::files::sync_trunk(&folder, None, busy).await;
            });
        }
        Ok(())
    }
}
