//! What is asked of the sessions: what is said to them, how they go on, and what they show.

use std::{ops::ControlFlow, sync::Arc};

use anyhow::{Context, Result, bail};
use icebow_proto::{Call, SessionId};
use serde_json::{Value, json};

use super::{By, own_screen};
use crate::host::{Host, Screen, sessions};

impl Host {
    pub(super) async fn of_sessions(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { from, screen, agent_peer } = by;
        let (sessions, results) = (&self.sessions, &self.results);
        let done = |()| Value::Null;
        let answer: Result<Value> = match call {
            Call::Send(said) => {
                let sent = sessions.take_said(said, screen).await?;
                if let Some(session) = sent["session"].as_str().filter(|_| !agent_peer) {
                    self.wrote_from(SessionId(session.to_owned()), from);
                }
                Ok(sent)
            }
            Call::StartTeam { session, team } => {
                if !agent_peer {
                    self.wrote_from(session.clone(), from);
                }
                let sessions = Arc::clone(sessions);
                let sent = tokio::task::spawn_blocking(move || sessions.start_team(&session, &team, screen)).await??;
                Ok(sent.answer())
            }
            Call::Consult(req) => self.consult_on(req, from, screen, agent_peer).await,
            Call::ResetSidecar { session, agent } => sessions.reset_sidecar(&session, &agent).map(done),
            Call::SetSidecarAccess { session, access, retry } => {
                let sessions = Arc::clone(sessions);
                tokio::task::spawn_blocking(move || sessions.set_sidecar_access(&session, access, retry, screen))
                    .await?
                    .map(done)
            }
            Call::ListSidecars { session } => sessions.list_sidecars_async(&session).await,
            Call::ReadSidecar { session, agent, include_history, child } => {
                sessions.read_sidecar_async(&session, &agent, include_history, child.as_ref()).await
            }
            Call::ReadMain { session, include_history, direct, from_child, from_handle } => {
                sessions
                    .read_main_async(&session, include_history, direct, from_child.as_ref(), from_handle.as_deref())
                    .await
            }
            Call::ReadMainDiff { session, file, project, turn, direct } => {
                sessions.read_main_diff_async(&session, file, project, turn, direct).await
            }
            Call::ReadMainFile { session, path, start_line, end_line, direct } => {
                sessions.read_main_file_async(&session, path, start_line, end_line, direct).await
            }
            Call::BrowseMainFiles { session, path, query, direct } => {
                sessions.browse_main_files_async(&session, path, query, direct).await
            }
            Call::SidecarMirrorBase { parent, child, repos, names } => {
                sessions.sidecar_mirror_base(&parent, child.as_ref(), &repos, &names)
            }
            Call::Describe { session } => sessions.describe(&session),
            Call::Prefer { session, option, value } => sessions.prefer(&session, &option, &value).map(done),
            Call::SwitchAgent { session, agent, resume, interrupt, chosen } => {
                let switched = if interrupt {
                    sessions.interrupt_with_agent(&session, &agent, resume, &chosen)
                } else {
                    sessions.switch_agent(&session, &agent, resume, &chosen)
                };
                switched.map(done)
            }
            Call::Withdraw { session, held } => sessions.withdraw(&session, &held).map(done),
            Call::Release { session } => {
                if !sessions.release(&session)? {
                    bail!("Nothing is waiting to be sent there, or it is still running.")
                }
                Ok(Value::Null)
            }
            Call::Settle { session } => sessions.settle_explicit(&session).map(done),
            Call::SettleHelper { session } => sessions.settle_helper(&session).map(done),
            Call::Archive { session, archived } => sessions.archive(&session, archived).map(done),
            Call::ClearArchived { sessions: ids } => {
                sessions.clear_archived(ids).await.map(|(cleared, kept)| json!({ "cleared": cleared, "kept": kept }))
            }
            Call::Pin { session, pinned } => sessions.pin(&session, pinned).map(done),
            Call::SessionProject { session, project, include } => {
                sessions.set_session_project(&session, &project, include).map(done)
            }
            Call::Draft { session, text, origin } => {
                let tag = if !origin.trim().is_empty() {
                    origin.as_str()
                } else {
                    from.map_or("", |device| device.0.as_str())
                };
                sessions.set_draft(&session, &text, tag).map(done)
            }
            Call::Choose { session, request, choice, override_agent, override_chosen } => {
                sessions.choose(&session, &request, &choice, override_agent.as_deref(), &override_chosen).map(done)
            }
            Call::Reply { session, request, answers } => sessions.reply(&session, &request, &answers).map(done),
            Call::Stop { session } => sessions.stop(&session).map(done),
            Call::Resume { session } => sessions.resume(&session).map(done),
            Call::RecoverNow { session } => sessions.recover_now(&session).map(done),
            Call::KeepWaiting { session } => sessions.keep_waiting(&session).map(done),
            Call::NudgeQuiet { session } => sessions.nudge_quiet(&session).map(done),
            Call::Compact { session, instructions, mode } => {
                sessions.compact(&session, instructions, mode).map(|turn| json!({ "turn": turn }))
            }
            Call::Fork { session, before } => sessions.fork(&session, before).await,
            Call::Rewind { session, to, then, files } => {
                if !agent_peer {
                    self.wrote_from(session.clone(), from);
                }
                sessions.rewind(&session, to, then, files, screen).await
            }
            Call::Move { session, act } => sessions.move_session(&session, act).await,
            Call::MoveIn { session, act } => {
                let from = from.and_then(|device| crate::vouch::computer_screened_by(self.home(), device));
                let from = from.context("Only a paired computer can move a session here.")?;
                sessions.move_in(&session, act, from).await
            }
            Call::TaskOutput { session, task } => sessions.task_output(&session, &task),
            Call::StopTask { session, task } => sessions.stop_task(&session, &task).map(done),
            Call::WatchBackground {
                session,
                name,
                kind,
                run_id,
                pid,
                workflow,
                branch,
                repo,
                command,
                cwd,
                on_done,
                wake_on_done,
                timeout_seconds,
                stop,
                task,
            } => {
                self.reject_if_read_only_role(&session, "watch_background")?;
                sessions
                    .watch_background(
                        &session,
                        sessions::WatchRequest {
                            name,
                            kind,
                            run_id,
                            pid,
                            workflow,
                            branch,
                            repo,
                            command,
                            cwd,
                            on_done,
                            wake_on_done,
                            timeout_seconds,
                            stop,
                            task,
                        },
                    )
                    .await
            }
            Call::SearchSessions { query } => results.search(query).await,
            Call::Find { session, projects, query } => sessions.find(session.as_ref(), &projects, query).await,
            Call::Draw { session, title, svg } => sessions.draw(&session, &title, &svg),
            Call::CanvasOpen { session, producer, id, title, html, state, focus, display, height } => {
                self.reject_if_read_only_role(&session, "canvas_open")?;
                sessions.canvas_open(&session, &producer, &id, &title, &html, state, focus, display, height)
            }
            Call::CanvasUpdate { session, producer, id, title, html, patches, state } => {
                self.reject_if_read_only_role(&session, "canvas_update")?;
                sessions.canvas_update(&session, &producer, &id, title.as_deref(), html.as_deref(), &patches, state)
            }
            Call::CanvasRead { session, producer, id, include_html } => {
                sessions.canvas_read(&session, &producer, &id, include_html)
            }
            Call::CanvasEvent { session, producer, id, action, payload } => {
                sessions.canvas_event(session.as_ref(), &producer, &id, &action, payload, screen)
            }
            Call::CanvasSetState { session, producer, id, patch } => {
                sessions.canvas_set_state(session.as_ref(), &producer, &id, patch)
            }
            Call::CanvasClose { session, producer, id } => sessions.canvas_close(session.as_ref(), &producer, &id),
            Call::CanvasShareAccounts {} => {
                own_screen(screen, "Canvases are shared")?;
                sessions.canvas_share_accounts().await
            }
            Call::CanvasShare { session, producer, id, theme, account_id } => {
                own_screen(screen, "Canvases are shared")?;
                if let Some(ref s) = session {
                    self.reject_if_read_only_role(s, "canvas_share")?;
                }
                sessions.canvas_share(session.as_ref(), &producer, &id, theme, account_id.as_deref()).await
            }
            Call::StartDevServer { session, command, name, folder, port, ready_pattern, wait } => {
                self.reject_if_read_only_role(&session, "start_dev_server")?;
                sessions.start_dev_server(&session, command, name, folder, port, ready_pattern, wait).await
            }
            Call::StopDevServer { session, target } => {
                self.reject_if_read_only_role(&session, "stop_dev_server")?;
                sessions.stop_dev_server(&session, target.as_deref())
            }
            Call::Busy { session, text, call } => {
                sessions.tool_busy(&session, text, call);
                Ok(Value::Null)
            }
            Call::Kept { since_ms } => Ok(json!({ "kept": sessions.kept(since_ms).await? })),
            Call::BringIn { since_ms, folders, passed } => sessions.bring_in(since_ms, folders, passed).map(done),
            Call::RetryPrepare { session } => sessions.retry_prepare(&session).map(done),
            call @ (Call::TeamRead { .. }
            | Call::BoardPost { .. }
            | Call::BoardTask { .. }
            | Call::TeamDeliverRemote { .. }
            | Call::TeamRemoteSync { .. }
            | Call::TeamRegisterRemote { .. }) => {
                let own_client = from.is_none() && screen == Screen::Own;
                sessions.answer_team_call(call, self.home(), from, false, own_client).await
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }
}
