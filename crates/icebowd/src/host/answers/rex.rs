//! What is asked of the Rex computers: their sessions, panes and windows.

use std::ops::ControlFlow;

use anyhow::{Result, bail};
use icebow_proto::{Call, HostId, SessionId};
use serde_json::{Value, json};

use super::By;
use crate::{
    agent::LONGEST_WAIT,
    host::{Host, plugins},
};

/// What an agent wants of a Rex computer, as the person is asked about it.
struct AskedOfRex {
    tool: &'static str,
    title: String,
    summary: &'static str,
    details: Vec<icebow_proto::RequestDetail>,
}

impl Host {
    /// Asks the person about `what` unless agents may do so unasked, and gives how much is left then of the
    /// `wait` the agent asked for: it would give up on a longer one, and do it all again.
    async fn allowed_on_rex(&self, asker: Option<&SessionId>, what: AskedOfRex, wait: u64) -> Result<u64> {
        let AskedOfRex { tool, title, summary, details } = what;
        let Some(asker) = asker else { bail!("Agent `{tool}` calls must specify `from_session`.") };
        if self.pairing.unasked(&HostId(icebow_proto::THIS_COMPUTER.to_owned())) {
            return Ok(wait);
        }
        let asked = tokio::time::Instant::now();
        let approved = self.sessions.request_plugin_approval(plugins::PluginApprovalPrompt {
            session: asker.clone(),
            title,
            summary: summary.to_owned(),
            details,
            confirm_label: "Allow".to_owned(),
            cancel_label: "Decline".to_owned(),
            wait_secs: LONGEST_WAIT,
        });
        if !approved.await? {
            bail!("Declined by the person. `{tool}` did not run.");
        }
        Ok(wait.min(LONGEST_WAIT.saturating_sub(asked.elapsed().as_secs())))
    }

    pub(super) async fn of_rex(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { agent_peer, .. } = by;
        let answer: Result<Value> = match call {
            Call::RexList { host } => self.rex.list(host.as_deref()).await,
            Call::RexAddHost { label, host, port, endpoints, icon } => {
                let status = self.rex.add_host_with_options(label, host, port, endpoints, icon)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexUpdateHost { id, label, icon, endpoints } => {
                let status = self.rex.update_host(&id, label, icon, endpoints)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexRemoveHost { id } => {
                self.rex.remove_host(&id)?;
                Ok(Value::Null)
            }
            Call::RexSetEnabled { id, enabled } => {
                let status = self.rex.set_enabled(&id, enabled)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexSetNotifyBlocked { id, notify_blocked } => {
                let status = self.rex.set_notify_blocked(&id, notify_blocked)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexSend {
                host,
                session,
                block,
                message,
                submit,
                notify_on_done,
                include_reply_hint,
                from_session,
                wait_seconds,
            } => {
                if let Some(ref sid) = from_session {
                    self.reject_if_read_only_role(sid, "message_rex")?;
                }
                let wait_seconds = if agent_peer {
                    let what = AskedOfRex {
                        tool: "message_rex",
                        title: format!("Send input to Rex `{host}` (`{session}`)"),
                        summary: "An agent wants to write to a Rex terminal session.",
                        details: vec![icebow_proto::RequestDetail {
                            label: "Terminal input".to_owned(),
                            text: plugins::PluginApprovalPrompt::shown(&message, plugins::MAX_APPROVAL_TEXT),
                        }],
                    };
                    self.allowed_on_rex(from_session.as_ref(), what, wait_seconds).await?
                } else {
                    wait_seconds
                };
                self.rex
                    .send(
                        &host,
                        &session,
                        block.as_deref(),
                        &message,
                        submit,
                        notify_on_done,
                        include_reply_hint,
                        from_session.as_ref(),
                        wait_seconds,
                    )
                    .await
            }
            Call::RexRead { host, session, block, lines } => {
                self.rex.read(&host, &session, block.as_deref(), lines).await
            }
            Call::RexStart {
                host,
                label,
                cwd,
                command,
                notify_on_done,
                include_reply_hint,
                from_session,
                wait_seconds,
            } => {
                if let Some(ref sid) = from_session {
                    self.reject_if_read_only_role(sid, "start_rex")?;
                }
                let wait_seconds = if agent_peer {
                    let target_host = if host.trim().is_empty() { "default Rex host" } else { host.trim() };
                    let mut details = Vec::new();
                    if let Some(ref cmd) = command {
                        details.push(icebow_proto::RequestDetail {
                            label: "Command".to_owned(),
                            text: plugins::PluginApprovalPrompt::shown(cmd, plugins::MAX_APPROVAL_TEXT),
                        });
                    }
                    if let Some(ref dir) = cwd {
                        details.push(icebow_proto::RequestDetail { label: "Directory".to_owned(), text: dir.clone() });
                    }
                    let what = AskedOfRex {
                        tool: "start_rex",
                        title: format!("Start Rex session on `{target_host}`"),
                        summary: "An agent wants to start a new Rex terminal session.",
                        details,
                    };
                    self.allowed_on_rex(from_session.as_ref(), what, wait_seconds).await?
                } else {
                    wait_seconds
                };
                self.rex
                    .start(
                        &host,
                        label.as_deref(),
                        cwd.as_deref(),
                        command.as_deref(),
                        notify_on_done,
                        include_reply_hint,
                        from_session.as_ref(),
                        wait_seconds,
                    )
                    .await
            }
            Call::RexWatch { .. } => Ok(Value::Null),
            Call::RexWrite { host, session, block, data } => {
                self.rex.write_raw(&host, &session, &block, &data.0)?;
                Ok(Value::Null)
            }
            Call::RexResize { host, session, block, cols, rows } => {
                self.rex.resize(&host, &session, &block, cols, rows)?;
                Ok(Value::Null)
            }
            Call::RexAddPane { host, session, anchor_block, cwd, mode } => {
                self.rex.add_pane(&host, &session, anchor_block.as_deref(), cwd.as_deref(), mode).await
            }
            Call::RexResizeSplit { host, session, before_block, after_block, direction, ratio } => {
                self.rex.resize_split(&host, &session, &before_block, &after_block, direction, ratio).await
            }
            Call::RexMovePane { host, session, block, anchor_block, direction, side } => {
                self.rex.move_pane(&host, &session, &block, &anchor_block, direction, side).await
            }
            Call::RexMergeWindow { host, session, block, anchor_block, direction, side } => {
                self.rex.merge_window(&host, &session, &block, &anchor_block, direction, side).await
            }
            Call::RexBreakPane { host, session, block } => self.rex.break_pane(&host, &session, &block).await,
            Call::RexSwapPanes { host, session, block, other_block } => {
                self.rex.swap_panes(&host, &session, &block, &other_block).await
            }
            Call::RexZoomPane { host, session, block, zoom } => self.rex.zoom_pane(&host, &session, &block, zoom).await,
            Call::RexFloatPane { host, session, block, bounds } => {
                self.rex.float_pane(&host, &session, &block, bounds).await
            }
            Call::RexResizeLayer { host, session, layer_id, bounds } => {
                self.rex.resize_layer(&host, &session, &layer_id, bounds).await
            }
            Call::RexRaiseLayer { host, session, layer_id } => self.rex.raise_layer(&host, &session, &layer_id).await,
            Call::RexSetLayerState { host, session, layer_id, minimized, focus } => {
                self.rex.set_layer_state(&host, &session, &layer_id, minimized, focus).await
            }
            Call::RexFocusPane { host, session, block } => self.rex.focus_pane(&host, &session, &block).await,
            Call::RexClosePane { host, session, block } => self.rex.close_pane(&host, &session, &block).await,
            Call::RexCloseWindow { host, session, window } => self.rex.close_window(&host, &session, &window).await,
            Call::RexRenameSession { host, session, label } => self.rex.rename_session(&host, &session, &label).await,
            Call::RexDeleteSession { host, session } => self.rex.delete_session(&host, &session).await,
            Call::RexTailnetPeers {} => {
                let peers = self.rex.tailnet_peers().await?;
                Ok(json!({ "peers": peers }))
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }
}
