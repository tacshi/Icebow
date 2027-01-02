use std::sync::atomic::Ordering;

use icebow_link::{Code, Given};
use icebow_proto::{Answer, Call, GitHubDetail, HostId, SessionId, Shell};

use super::{Asking, Invitation, Keeper, Printed, Said, SubscribeMode, Update, emit};

impl Keeper {
    pub(super) fn answered(&mut self, id: u64, answer: Answer) {
        let Some(asked) = self.shared.answered(id) else { return };
        if matches!(asked.asking, Asking::Said { .. }) {
            self.shared.outbox.answered(id);
        }
        if let Asking::Reply(reply) = asked.asking {
            let outcome = match answer {
                Answer::Ok(value) => Ok(value),
                Answer::Error(why) => Err(why),
            };
            let _ = reply.send(outcome);
            return;
        }
        match answer {
            Answer::Ok(value) => {
                match asked.asking {
                    Asking::Subscribe => {
                        if let Some(synced) = &self.subscribe_synced {
                            synced.store(true, Ordering::Release);
                        }
                        self.shared.subscribe_synced.store(true, Ordering::Release);
                        self.shared.notify_watchdog();
                        return;
                    }
                    Asking::Watch(session) => {
                        let timeline = self.timelines.entry(session.clone()).or_default();
                        if !timeline.synced {
                            timeline.synced = true;
                            emit(&self.hear, Update::Steps { session, steps: timeline.steps.clone() });
                        }
                        return;
                    }
                    Asking::PluginCall { scope, plugin, canvas, call_id } => {
                        let result = value.get("result").cloned().unwrap_or(serde_json::Value::Null);
                        emit(&self.hear, Update::PluginAnswered { scope, plugin, canvas, call_id, result: Ok(result) });
                        return;
                    }
                    Asking::Said { follow_up } => {
                        emit(&self.hear, Update::Taken(Said(id)));
                        if let Some(session) = value.get("session").and_then(|session| session.as_str()) {
                            let session = SessionId(session.to_owned());
                            self.shared.watch(&session);
                            self.follow_light(&session);
                            if !follow_up {
                                emit(&self.hear, Update::Started(session.clone()));
                            }
                            let (turn, held) = (value["turn"].as_u64(), value["held"].as_str().map(str::to_owned));
                            if turn.is_some() || held.is_some() {
                                emit(
                                    &self.hear,
                                    Update::Sent {
                                        session,
                                        turn,
                                        held,
                                        tracks_delivery: value["tracks_delivery"] == true,
                                    },
                                );
                            }
                        }
                        if let Some(invoked) = value.get("sidecar_invoked")
                            && let (Some(parent), Some(child), Some(agent), Some(handle)) = (
                                invoked["parent"].as_str(),
                                invoked["child"].as_str(),
                                invoked["agent"].as_str(),
                                invoked["handle"].as_str(),
                            )
                        {
                            let host = invoked["host"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| HostId(s.to_owned()));
                            emit(
                                &self.hear,
                                Update::SidecarInvoked {
                                    parent: SessionId(parent.to_owned()),
                                    child: SessionId(child.to_owned()),
                                    host,
                                    agent: agent.to_owned(),
                                    handle: handle.to_owned(),
                                },
                            );
                        }
                        return;
                    }
                    Asking::Push => {
                        if let Some(pushes) = value["pushes"].as_bool() {
                            emit(&self.hear, Update::Pushes(pushes));
                        }
                        return;
                    }
                    Asking::Look => {
                        if let Ok(picture) = serde_json::from_value(value["picture"].clone()) {
                            emit(&self.hear, Update::Picture(Box::new(picture)));
                        } else if value["unchanged"] == true {
                            emit(
                                &self.hear,
                                Update::PictureUnchanged { clipboard_seq: value["clipboard_seq"].as_u64() },
                            );
                        }
                        return;
                    }
                    Asking::RexList => {
                        if let Ok(list) = serde_json::from_value(value) {
                            emit(&self.hear, Update::RexList(Box::new(list)));
                        }
                        return;
                    }
                    Asking::RexRead => {
                        if let Ok(pane) = serde_json::from_value(value) {
                            emit(&self.hear, Update::RexRead(Box::new(pane)));
                        }
                        return;
                    }
                    Asking::RexSend => {
                        if let Ok(sent) = serde_json::from_value(value) {
                            emit(&self.hear, Update::RexSent(Box::new(sent)));
                        }
                        return;
                    }
                    Asking::RexStart => {
                        if let Ok(started) = serde_json::from_value(value) {
                            emit(&self.hear, Update::RexStarted(Box::new(started)));
                        }
                        return;
                    }
                    Asking::RexAddPane { .. } => {
                        if let Ok(added) = serde_json::from_value(value) {
                            emit(&self.hear, Update::RexPaneAdded(Box::new(added)));
                        }
                        return;
                    }
                    Asking::RexClosePane => {
                        let host_id = value["host_id"].as_str().unwrap_or_default().to_owned();
                        let session_id = value["session_id"].as_str().unwrap_or_default().to_owned();
                        let block_id = value["block_id"].as_str().unwrap_or_default().to_owned();
                        if !session_id.is_empty() && !block_id.is_empty() {
                            emit(&self.hear, Update::RexPaneClosed { host_id, session_id, block_id });
                        }
                        return;
                    }
                    Asking::RexRenameSession => {
                        let host_id = value["host_id"].as_str().unwrap_or_default().to_owned();
                        let session_id = value["session_id"].as_str().unwrap_or_default().to_owned();
                        let label = value["label"].as_str().unwrap_or_default().to_owned();
                        if !session_id.is_empty() {
                            emit(&self.hear, Update::RexSessionRenamed { host_id, session_id, label });
                        }
                        return;
                    }
                    Asking::RexDeleteSession => {
                        let host_id = value["host_id"].as_str().unwrap_or_default().to_owned();
                        let session_id = value["session_id"].as_str().unwrap_or_default().to_owned();
                        if !session_id.is_empty() {
                            emit(&self.hear, Update::RexSessionDeleted { host_id, session_id });
                        }
                        return;
                    }
                    Asking::JobFiles => {
                        if let (Some(job), Some(from), Ok(files)) = (
                            value["job"].as_str(),
                            value["from"].as_str(),
                            serde_json::from_value(value["handed"].clone()),
                        ) && let Some(from) = self.result_address(from)
                        {
                            emit(
                                &self.hear,
                                Update::JobFiles { job: icebow_proto::JobId(job.to_owned()), from, files },
                            );
                        }
                        return;
                    }
                    Asking::StartJob => {
                        if let Some(job) = value["job"].as_str() {
                            emit(&self.hear, Update::JobStarted(icebow_proto::JobId(job.to_owned())));
                        }
                        return;
                    }
                    Asking::GitHubList(asked) => {
                        if let Ok(list) = serde_json::from_value(value["list"].clone()) {
                            emit(&self.hear, Update::GitHubList { asked, list: Ok(Box::new(list)) });
                        }
                        return;
                    }
                    Asking::ForgeRepos { search_remote } => {
                        if let Some(repos) = value.get("repos")
                            && let Ok(response) =
                                serde_json::from_value::<icebow_proto::ForgeReposResponse>(repos.clone())
                        {
                            emit(&self.hear, Update::ForgeRepos { search_remote, response: Box::new(response) });
                        }
                        return;
                    }
                    Asking::ManagedProjectStatus(project) => {
                        if let Some(status) = value.get("status")
                            && let Ok(status) =
                                serde_json::from_value::<icebow_proto::ManagedProjectStatus>(status.clone())
                        {
                            emit(&self.hear, Update::ManagedProjectStatus { project, status });
                        }
                        return;
                    }
                    Asking::GitStatus(session) => {
                        if let Ok(checkouts) = serde_json::from_value(value["checkouts"].clone()) {
                            emit(&self.hear, Update::Checkouts { session, checkouts });
                        }
                        return;
                    }
                    Asking::GitAct(session) => {
                        let checkouts = serde_json::from_value(value["checkouts"].clone()).unwrap_or_default();
                        emit(&self.hear, Update::GitActed { session, done: Ok(checkouts) });
                        return;
                    }
                    Asking::ForgeAct(on) => {
                        let mut acted: Option<Box<GitHubDetail>> = serde_json::from_value(value["acted"].clone()).ok();
                        if let Some(detail) = &mut acted {
                            self.reach_pictures(detail);
                        }
                        emit(&self.hear, Update::GitHubActed { on, done: Ok(acted) });
                        return;
                    }
                    Asking::OpenTerminal { .. } => {
                        if let Ok(shell) = serde_json::from_value::<Shell>(value["terminal"].clone()) {
                            self.shared.follow(&shell.id, true);
                            let tag = value["tag"].as_str().map(str::to_owned);
                            emit(&self.hear, Update::TerminalOpened { shell, tag });
                        }
                        return;
                    }
                    Asking::ReadFile { session, path } => {
                        if id != self.shared.latest_read_file_id.load(Ordering::Acquire) {
                            return;
                        }
                        if let Some(file) = value.get("file")
                            && let Ok(file) = serde_json::from_value(file.clone())
                        {
                            let of = value["of"].as_str().map(|s| SessionId(s.to_owned())).unwrap_or(session);
                            let from = value["from"].as_str().and_then(|from| self.result_address(from));
                            emit(
                                &self.hear,
                                Update::FileRead { session: of, requested: Some(path), file: Box::new(file), from },
                            );
                        }
                        return;
                    }
                    Asking::RemoveManagedProject(_) | Asking::Answer { .. } | Asking::TeamRead(_) | Asking::Other => {}
                    Asking::Reply(_) => unreachable!(),
                }
                if let Some(session) = value.get("session").and_then(|session| session.as_str()) {
                    let session = SessionId(session.to_owned());
                    self.shared.watch(&session);
                    self.follow_light(&session);
                    emit(&self.hear, Update::Started(session.clone()));
                    let (turn, held) = (value["turn"].as_u64(), value["held"].as_str().map(str::to_owned));
                    if turn.is_some() || held.is_some() {
                        emit(
                            &self.hear,
                            Update::Sent { session, turn, held, tracks_delivery: value["tracks_delivery"] == true },
                        );
                    }
                }
                if let Some(of) = value["of"].as_str()
                    && value.get("openers").is_some()
                {
                    let openers = serde_json::from_value(value["openers"].clone()).unwrap_or_default();
                    let opener = value["opener"].as_str().map(str::to_owned);
                    emit(&self.hear, Update::Opened { session: SessionId(of.to_owned()), openers, opener });
                }
                if let Ok(shell) = serde_json::from_value::<Shell>(value["terminal"].clone()) {
                    self.shared.follow(&shell.id, true);
                    let tag = value["tag"].as_str().map(str::to_owned);
                    emit(&self.hear, Update::TerminalOpened { shell, tag });
                }
                if let Ok(terminals) = serde_json::from_value(value["terminals"].clone()) {
                    emit(&self.hear, Update::Terminals(terminals));
                }
                if let Ok(devices) = serde_json::from_value(value["devices"].clone()) {
                    emit(&self.hear, Update::Devices(devices));
                }
                let code = value["code"].as_str().and_then(Code::parse);
                let long = value["long"].as_str().and_then(|long| Given::parse(long).ok());
                if let (Some(code), Some(Given::Far(long))) = (code, long) {
                    emit(&self.hear, Update::Invited(Invitation { code, long }));
                }
                if let Some(pushes) = value["pushes"].as_bool() {
                    emit(&self.hear, Update::Pushes(pushes));
                }
                if let Some(address) = value["web"].as_str() {
                    emit(&self.hear, Update::WebAddress(address.to_owned()));
                }
                if let Some(relays) = value["relays"].as_str() {
                    emit(&self.hear, Update::Relays(relays.to_owned()));
                }
                if let Ok(settings) = serde_json::from_value(value["settings"].clone()) {
                    emit(&self.hear, Update::Settings(Box::new(settings)));
                }
                if let Some(plugins) = value.get("plugins")
                    && let Ok(plugins) = serde_json::from_value(plugins.clone())
                {
                    emit(&self.hear, Update::Plugins(plugins));
                }
                if let Some(preview) = value.get("preview")
                    && let Ok(preview) = serde_json::from_value(preview.clone())
                {
                    emit(&self.hear, Update::PluginUpdatePreview(Box::new(preview)));
                }
                if let Some(source_items) = value.get("source_items")
                    && let (Some(prefix), Some(query), Ok(items)) = (
                        value["prefix"].as_str(),
                        value["query"].as_str(),
                        serde_json::from_value(source_items.clone()),
                    )
                {
                    emit(
                        &self.hear,
                        Update::PluginSourceItems { prefix: prefix.to_owned(), query: query.to_owned(), items },
                    );
                }
                if let Ok(permissions) = serde_json::from_value(value["permissions"].clone()) {
                    emit(&self.hear, Update::Permissions(permissions));
                }
                if let (Ok(host), Ok(reach)) =
                    (serde_json::from_value(value["host"].clone()), serde_json::from_value(value["reach"].clone()))
                {
                    emit(&self.hear, Update::Reach { host, reach, name: value["name"].as_str().map(str::to_owned) });
                }
                if let Ok(screen) = serde_json::from_value(value["screen"].clone()) {
                    emit(&self.hear, Update::Joined { screen, name: value["name"].as_str().map(str::to_owned) });
                }
                if let (Some(by), Some(from), Ok(files)) =
                    (value["by"].as_str(), value["from"].as_str(), serde_json::from_value(value["attached"].clone()))
                    && let Some(from) = self.result_address(from)
                {
                    emit(&self.hear, Update::Attached { session: SessionId(by.to_owned()), from, files });
                }
                if let Some(team) = value.get("team")
                    && let Ok(team) = serde_json::from_value(team.clone())
                {
                    emit(&self.hear, Update::Team(Box::new(team)));
                }
                if let Some(patched) = value.get("patched")
                    && let Ok(patched) = serde_json::from_value(patched.clone())
                {
                    emit(&self.hear, Update::Patched(Box::new(patched)));
                }
                if let Some(found) = value.get("found")
                    && let Ok(found) = serde_json::from_value(found.clone())
                {
                    emit(&self.hear, Update::Found(found));
                }
                if let (Some(query), Some(matches)) = (value["query"].as_str(), value.get("matches"))
                    && let Ok(matches) = serde_json::from_value(matches.clone())
                {
                    emit(&self.hear, Update::SessionMatches { query: query.to_owned(), matches });
                }
                if let Some(listing) = value.get("listing")
                    && let Ok(listing) = serde_json::from_value(listing.clone())
                {
                    emit(&self.hear, Update::Folders(listing));
                }
                if let Some(listing) = value.get("files_listing")
                    && let Ok(listing) = serde_json::from_value(listing.clone())
                {
                    emit(&self.hear, Update::BrowsedFiles(listing));
                }
                if let Some(peers) = value.get("peers")
                    && let Ok(peers) = serde_json::from_value(peers.clone())
                {
                    emit(&self.hear, Update::RexTailnetPeers(peers));
                }
                if let Some(kept) = value.get("kept")
                    && let Ok(kept) = serde_json::from_value(kept.clone())
                {
                    emit(&self.hear, Update::Kept(kept));
                }
                if let Some(branches) = value.get("branches")
                    && let Ok(branches) = serde_json::from_value(branches.clone())
                {
                    emit(&self.hear, Update::Branches(branches));
                }
                if let Some(detail) = value.get("detail")
                    && let Ok(mut detail) = serde_json::from_value(detail.clone())
                {
                    self.reach_pictures(&mut detail);
                    emit(&self.hear, Update::GitHubDetail(Box::new(detail)));
                }
                let check_log = &value["check_log"];
                if let (Some(commit), Some(check), Some(log)) =
                    (check_log["commit"].as_str(), check_log["check"].as_str(), check_log["log"].as_str())
                {
                    if check_log["url"].is_null() {
                        emit(&self.hear, Update::Refused("Update the host to load logs for this check.".into()));
                        return;
                    }
                    emit(
                        &self.hear,
                        Update::GitHubCheckLog {
                            commit: commit.to_owned(),
                            check: check.to_owned(),
                            url: check_log["url"].as_str().unwrap_or_default().to_owned(),
                            log: log.to_owned(),
                        },
                    );
                }
                let pull_files = &value["pull_files"];
                if let (Some(repo), Some(number), Ok(files)) = (
                    pull_files["repo"].as_str(),
                    pull_files["number"].as_u64(),
                    serde_json::from_value(pull_files["files"].clone()),
                ) {
                    if pull_files["head"].is_null() {
                        emit(&self.hear, Update::Refused("Update the host to load files for this revision.".into()));
                        return;
                    }
                    emit(
                        &self.hear,
                        Update::GitHubPullFiles {
                            repo: repo.to_owned(),
                            number,
                            head: pull_files["head"].as_str().unwrap_or_default().to_owned(),
                            files,
                        },
                    );
                }
                if let Some(invoked) = value.get("sidecar_invoked")
                    && let (Some(parent), Some(child), Some(agent), Some(handle)) = (
                        invoked["parent"].as_str(),
                        invoked["child"].as_str(),
                        invoked["agent"].as_str(),
                        invoked["handle"].as_str(),
                    )
                {
                    let host =
                        invoked["host"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| HostId(s.to_owned()));
                    emit(
                        &self.hear,
                        Update::SidecarInvoked {
                            parent: SessionId(parent.to_owned()),
                            child: SessionId(child.to_owned()),
                            host,
                            agent: agent.to_owned(),
                            handle: handle.to_owned(),
                        },
                    );
                }
                if let Ok(computers) = serde_json::from_value(value["computers"].clone()) {
                    emit(&self.hear, Update::Computers(computers));
                }
                if let Some(clipboard) = value.get("clipboard")
                    && let Ok(content) = serde_json::from_value::<icebow_proto::ClipboardContent>(clipboard.clone())
                {
                    emit(&self.hear, Update::RemoteClipboard(content));
                }
                if let Ok(picture) = serde_json::from_value(value["simulator_picture"].clone()) {
                    emit(&self.hear, Update::SimulatorPicture(Box::new(picture)));
                }
                let printed = &value["printed"];
                if let (Some(session), Some(task), Some(text)) =
                    (printed["session"].as_str(), printed["task"].as_str(), printed["text"].as_str())
                {
                    let (session, task, text) = (SessionId(session.to_owned()), task.to_owned(), text.to_owned());
                    let (cut, unseen) = (printed["cut"] == true, printed["unseen"] == true);
                    emit(&self.hear, Update::Printed(Printed { session, task, text, cut, unseen }));
                }
                if let (Some(by), Some(from), Ok(files)) =
                    (value["by"].as_str(), value["from"].as_str(), serde_json::from_value(value["handed"].clone()))
                    && let Some(from) = self.result_address(from)
                {
                    emit(&self.hear, Update::Files { session: SessionId(by.to_owned()), from, files });
                }
                if value.get("handed").is_none()
                    && let Some(job) = value["job"].as_str()
                {
                    emit(&self.hear, Update::JobStarted(icebow_proto::JobId(job.to_owned())));
                }
                if let Some(status) = value.get("status")
                    && let Ok(status) = serde_json::from_value::<icebow_proto::JobStatus>(status.clone())
                {
                    emit(&self.hear, Update::JobStatus(Box::new(status)));
                }
                if let (Some(of), Some(file)) = (value["of"].as_str(), value.get("file"))
                    && let Ok(file) = serde_json::from_value(file.clone())
                {
                    let from = value["from"].as_str().and_then(|from| self.result_address(from));
                    emit(
                        &self.hear,
                        Update::FileRead {
                            session: SessionId(of.to_owned()),
                            requested: None,
                            file: Box::new(file),
                            from,
                        },
                    );
                }
                if let (Some(of), Some(artifacts)) = (value["of"].as_str(), value.get("artifacts"))
                    && let Ok(artifacts) = serde_json::from_value(artifacts.clone())
                {
                    emit(&self.hear, Update::Artifacts { session: SessionId(of.to_owned()), artifacts });
                }
            }
            Answer::Error(_) if matches!(asked.asking, Asking::Subscribe) => {
                self.shared.hang_up(true);
            }
            Answer::Error(why) if matches!(asked.asking, Asking::Said { .. }) => {
                emit(&self.hear, Update::Unsent { said: Said(id), why })
            }
            Answer::Error(_) if matches!(asked.asking, Asking::Push) => emit(&self.hear, Update::Pushes(false)),
            Answer::Error(_) if matches!(asked.asking, Asking::Watch(_)) => {
                if let Asking::Watch(session) = asked.asking {
                    self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).retain(|s| *s != session);
                }
            }
            Answer::Error(why) if matches!(asked.asking, Asking::Look) => emit(&self.hear, Update::PictureRefused(why)),
            Answer::Error(why) if matches!(asked.asking, Asking::OpenTerminal { .. }) => {
                if let Asking::OpenTerminal { tag } = asked.asking {
                    emit(&self.hear, Update::TerminalFailed { tag, why });
                }
            }
            Answer::Error(why) => match asked.asking {
                Asking::RexAddPane { host, session } => {
                    emit(&self.hear, Update::RexAddPaneFailed { host, session, why });
                }
                Asking::PluginCall { scope, plugin, canvas, call_id } => {
                    emit(&self.hear, Update::PluginAnswered { scope, plugin, canvas, call_id, result: Err(why) });
                }
                Asking::ForgeRepos { search_remote } => {
                    emit(&self.hear, Update::ForgeReposFailed { search_remote, why });
                }
                Asking::ManagedProjectStatus(project) | Asking::RemoveManagedProject(project) => {
                    emit(&self.hear, Update::ManagedProjectFailed { project, why });
                }
                Asking::GitAct(session) => emit(&self.hear, Update::GitActed { session, done: Err(why) }),
                Asking::TeamRead(root) => emit(&self.hear, Update::TeamReadFailed { root, why }),
                Asking::Answer { session, request } => {
                    emit(&self.hear, Update::AnswerRefused { session, request, why });
                }
                Asking::ForgeAct(on) => emit(&self.hear, Update::GitHubActed { on, done: Err(why) }),
                Asking::GitHubList(asked) => emit(&self.hear, Update::GitHubList { asked, list: Err(why) }),
                Asking::GitStatus(_) => {}
                Asking::ReadFile { .. } => {
                    if id == self.shared.latest_read_file_id.load(Ordering::Acquire) {
                        emit(&self.hear, Update::Refused(why));
                    }
                }
                _ => emit(&self.hear, Update::Refused(why)),
            },
        }
    }

    /// Narrows a `SubscribeMode::Light { session: None }` subscription to `session` once started,
    /// so a shell sequence gap or reconnect fetches that session instead of an empty snapshot.
    fn follow_light(&mut self, session: &SessionId) {
        if let SubscribeMode::Light { session: tracked @ None } = &mut self.subscribe {
            *tracked = Some(session.clone());
            if self.shared.light_errand.load(Ordering::Relaxed) {
                let _ = self.shared.awaited(Call::SubscribeLight { session: Some(session.clone()) }, Asking::Subscribe);
            }
        }
    }
}
