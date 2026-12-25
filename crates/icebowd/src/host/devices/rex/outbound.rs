//! Outbound Icebow -> Rex control RPCs (`list`, `send`, `start`, pane lifecycle, `read`, and
//! live `rex.data.terminal.v1` terminal streaming).

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use futures_util::{StreamExt, stream};
use icebow_proto::{
    RexAddMode, RexHostDetail, RexListSnapshot, RexPaneSnapshot, RexSplitDirection, RexSplitSide, SessionId,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::hub::RexChunkStream;
use super::hub::{BoxFuture, OpenedStream, RexStreamBackend};
use super::stream::{BoxedRexStream, RexTerminalStream};
use super::{
    DEFAULT_REX_READ_LINES, HostEntry, MAX_ICEBOW_TO_REX_WAIT_SECONDS, MAX_REX_READ_LINES, MAX_REX_SESSION_LABEL_CHARS,
    REX_CLIENT_LABEL, REX_RPC_TIMEOUT, REX_SUBMIT_PAUSE, RexBridge,
    client::RexClient,
    config::{encode_terminal_input, tail_lines},
    query::{fetch_rex_sessions, fetch_terminal_meta, resolve_rex_block},
    stream::{REX_TERMINAL_SUBPROTOCOL, decode_ticket},
    transport::{RexDataTarget, dial_data_hello, dial_data_resume},
};
use crate::host::RexBlockKey;
use std::sync::Weak;

impl RexBridge {
    /// Lists configured and discovered Rex hosts and, for every connected host, its live sessions
    /// and terminal blocks (including title, pwd, and OSC 7501 program status) as a typed
    /// [`RexListSnapshot`].
    pub(in crate::host) async fn list_snapshot(self: &Arc<Self>, host_filter: Option<&str>) -> Result<RexListSnapshot> {
        let filter = host_filter.map(str::trim).filter(|s| !s.is_empty());
        let hosts = self.all_hosts();
        let matched: Vec<HostEntry> =
            hosts.into_iter().filter(|entry| filter.is_none_or(|f| entry.matches(f))).collect();

        if let Some(f) = filter
            && matched.is_empty()
        {
            bail!("No configured Rex host matches `{f}`. Add it in Settings -> Network -> Rex.");
        }

        const HOST_LIST_CONCURRENCY: usize = 6;
        let mut indexed: Vec<(usize, RexHostDetail)> = stream::iter(matched.into_iter().enumerate())
            .map(|(idx, entry)| {
                let this = self.clone();
                async move {
                    let (status, client_opt) = this.status_and_client_for_entry(&entry);

                    let mut sessions = Vec::new();
                    let mut query_error = None;
                    if let Some(client) = client_opt {
                        match fetch_rex_sessions(&client).await {
                            Ok(list) => {
                                this.sync_blocked_from_sessions(&entry.id, &list);
                                sessions = list;
                            }
                            Err(err) => query_error = Some(err.to_string()),
                        }
                    }
                    (
                        idx,
                        RexHostDetail {
                            id: status.id,
                            label: status.label,
                            host: status.host,
                            endpoints: status.endpoints,
                            port: status.port,
                            enabled: status.enabled,
                            notify_blocked: status.notify_blocked,
                            state: status.state,
                            client_label: status.client_label,
                            error: query_error.or(status.error),
                            sessions,
                            icon: status.icon,
                            discovered_from: status.discovered_from,
                            server_host_id: status.server_host_id,
                            is_local: status.is_local,
                        },
                    )
                }
            })
            .buffer_unordered(HOST_LIST_CONCURRENCY)
            .collect()
            .await;
        indexed.sort_by_key(|(idx, _)| *idx);
        let hosts_out: Vec<RexHostDetail> = indexed.into_iter().map(|(_, detail)| detail).collect();

        let sample_label =
            hosts_out.iter().find_map(|h| h.client_label.as_deref()).unwrap_or(REX_CLIENT_LABEL).to_owned();
        Ok(RexListSnapshot {
            hosts: hosts_out,
            rex_reply_hint: format!(
                "From any Rex pane, call `rex -C {sample_label} actions` or `rex -C {sample_label} do icebow.message_session session=<id> message=... reply_back=true --json`."
            ),
        })
    }

    /// Lists configured Rex hosts and, for every connected host, its live sessions and terminal
    /// blocks (including title, pwd, and OSC 7501 program status).
    pub(in crate::host) async fn list(self: &Arc<Self>, host_filter: Option<&str>) -> Result<Value> {
        let snap = self.list_snapshot(host_filter).await?;
        Ok(serde_json::to_value(snap)?)
    }

    /// Sends text/instructions to a Rex terminal block, wrapping multiline prompts in bracketed
    /// paste when `submit` is true, optionally pressing Enter (`\r`), appending a reply hint for
    /// coding agents, arming an OSC 7501 auto-wake watch (with push suppression), and optionally
    /// waiting inline up to `wait_seconds` for completion.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) async fn send(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        message: &str,
        submit: bool,
        notify_on_done: bool,
        include_reply_hint: bool,
        from_session: Option<&SessionId>,
        wait_seconds: u64,
    ) -> Result<Value> {
        if message.is_empty() {
            bail!("message_rex needs a non-empty `message`.");
        }
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();
        let target = resolve_rex_block(&client, session, block).await?;

        let wire_text = if include_reply_hint && let Some(sid) = from_session {
            format!(
                "{message}\n(To reply back to Icebow session {0}, run: rex -C {active_label} do icebow.message_session session={0} message=\"...\" reply_back=true --json)",
                sid.0
            )
        } else {
            message.to_owned()
        };

        let wait_secs = wait_seconds.min(MAX_ICEBOW_TO_REX_WAIT_SECONDS);
        let want_async_watch = notify_on_done && submit && from_session.is_some();
        let want_watch = want_async_watch || wait_secs > 0;
        let watch_key = (cfg.id.clone(), target.session_id.clone(), target.block_id.clone());

        let armed = if want_watch {
            let (waiter_tx, waiter_rx) = if wait_secs > 0 {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let watch_id = self.arm_block_watch(
                cfg.id.clone(),
                cfg.label.clone(),
                target.session_id.clone(),
                target.session_label.clone(),
                target.block_id.clone(),
                target.block_label.clone(),
                from_session.cloned(),
                want_async_watch,
                waiter_tx,
            );
            Some((watch_id, waiter_rx))
        } else {
            None
        };

        let (bytes_written, submitted) =
            match write_terminal_message(&client, &target.session_id, &target.block_id, &wire_text, submit).await {
                Ok(written) => written,
                Err(err) => {
                    if let Some((watch_id, _)) = armed {
                        self.disarm_block_watch(&watch_key, watch_id);
                    }
                    return Err(err);
                }
            };

        if let Some(sid) = from_session {
            self.record_outbound_send(sid, &cfg.id, &target.session_id, &target.block_id);
        }

        let _ = self.pane_events.send(watch_key.clone());

        let mut out = json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": target.session_id,
            "session_label": target.session_label,
            "block_id": target.block_id,
            "block_label": target.block_label,
            "bytes_written": bytes_written,
            "submitted": submitted,
            "watching_status": want_async_watch,
            "client_label": active_label,
        });

        if let Some((watch_id, Some(waiter_rx))) = armed {
            self.await_block_watch_into(
                &client,
                &watch_key,
                watch_id,
                waiter_rx,
                wait_secs,
                want_async_watch,
                &mut out,
            )
            .await;
        }

        Ok(out)
    }

    /// Creates a new Rex session with one terminal block (`com.superlogical.terminal.shell`),
    /// optionally labeled, started in `cwd`, and running an initial `command`. When invoked from
    /// an Icebow session, sets `ICEBOW_SESSION`/`ICEBOW_REX_CLIENT` (plus `ICEBOW_REPLY_HINT` when
    /// `include_reply_hint` is true), optionally arms an OSC 7501 auto-wake watch (with push
    /// suppression), and optionally waits inline up to `wait_seconds` for completion.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) async fn start(
        self: &Arc<Self>,
        host: &str,
        label: Option<&str>,
        cwd: Option<&str>,
        command: Option<&str>,
        notify_on_done: bool,
        include_reply_hint: bool,
        from_session: Option<&SessionId>,
        wait_seconds: u64,
    ) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();
        let reply_hint = if include_reply_hint && let Some(sid) = from_session {
            Some(format!(
                "rex -C {active_label} do icebow.message_session session={} message=\"...\" reply_back=true --json",
                sid.0
            ))
        } else {
            None
        };

        let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
        let clean_cwd = cwd.map(str::trim).filter(|s| !s.is_empty());
        let clean_cmd = command.map(str::trim).filter(|s| !s.is_empty());

        let mut options = serde_json::Map::new();
        if let Some(dir) = clean_cwd {
            options.insert("cwd".to_owned(), json!(dir));
        }
        if let Some(cmd) = clean_cmd {
            let input = if cmd.ends_with('\r') || cmd.ends_with('\n') { cmd.to_owned() } else { format!("{cmd}\r") };
            options.insert("initial_input".to_owned(), json!(input));
        }
        if let Some(sid) = from_session {
            let mut env = serde_json::Map::new();
            env.insert("ICEBOW_SESSION".to_owned(), json!(sid.0));
            env.insert("ICEBOW_REX_CLIENT".to_owned(), json!(active_label));
            if let Some(ref hint) = reply_hint {
                env.insert("ICEBOW_REPLY_HINT".to_owned(), json!(hint));
            }
            options.insert("env".to_owned(), Value::Object(env));
        }

        let mut block = serde_json::Map::new();
        block.insert("flavor".to_owned(), json!("com.superlogical.terminal.shell"));
        if let Some(lbl) = clean_label {
            block.insert("label".to_owned(), json!(lbl));
        }
        if !options.is_empty() {
            block.insert("options".to_owned(), Value::Object(options));
        }

        let mut payload = serde_json::Map::new();
        if let Some(lbl) = clean_label {
            payload.insert("label".to_owned(), json!(lbl));
        }
        payload.insert(
            "initial_windows".to_owned(),
            json!([{
                "window_label": "main",
                "layout": { "block": Value::Object(block) }
            }]),
        );

        let created = client
            .call("session.create", Value::Object(payload), REX_RPC_TIMEOUT)
            .await
            .context("create Rex session")?;
        let session_id = created["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex session.create returned no session_id"))?
            .to_owned();
        let block_id = created["initial_windows"]
            .as_array()
            .and_then(|wins| wins.first())
            .and_then(|w| w["block_ids"].as_array())
            .and_then(|ids| ids.first())
            .and_then(|id| id.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex session.create returned no terminal block_id"))?
            .to_owned();

        if let Some(sid) = from_session {
            self.record_outbound_send(sid, &cfg.id, &session_id, &block_id);
        }

        let session_label = if let Some(lbl) = clean_label {
            lbl.to_owned()
        } else {
            client
                .call("session.list", json!({}), Duration::from_secs(3))
                .await
                .ok()
                .and_then(|list| {
                    list["sessions"]
                        .as_array()?
                        .iter()
                        .find(|s| s["session_id"].as_str() == Some(session_id.as_str()))
                        .and_then(|s| s["label"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| session_id.clone())
        };
        let block_label = clean_label.unwrap_or_default().to_owned();

        let wait_secs = wait_seconds.min(MAX_ICEBOW_TO_REX_WAIT_SECONDS);
        let want_async_watch = notify_on_done && from_session.is_some();
        let want_watch = want_async_watch || wait_secs > 0;
        let watch_key = (cfg.id.clone(), session_id.clone(), block_id.clone());

        let armed = if want_watch {
            let (waiter_tx, waiter_rx) = if wait_secs > 0 {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let watch_id = self.arm_block_watch(
                cfg.id.clone(),
                cfg.label.clone(),
                session_id.clone(),
                session_label.clone(),
                block_id.clone(),
                block_label.clone(),
                from_session.cloned(),
                want_async_watch,
                waiter_tx,
            );
            Some((watch_id, waiter_rx))
        } else {
            None
        };

        let _ = self.pane_events.send(watch_key.clone());
        self.schedule_list_refresh();

        let mut out = json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": session_id,
            "session_label": session_label,
            "block_id": block_id,
            "block_label": block_label,
            "watching_status": want_async_watch,
            "client_label": active_label,
            "reply_hint": reply_hint,
        });

        if let Some((watch_id, Some(waiter_rx))) = armed {
            self.await_block_watch_into(
                &client,
                &watch_key,
                watch_id,
                waiter_rx,
                wait_secs,
                want_async_watch,
                &mut out,
            )
            .await;
        }

        Ok(out)
    }

    /// Creates a new shell terminal window (`session.new_window`) or directional split pane
    /// (`session.new_split`) inside an existing Rex session.
    pub(in crate::host) async fn add_pane(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        anchor_block: Option<&str>,
        cwd: Option<&str>,
        mode: RexAddMode,
    ) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();

        let mut block = serde_json::Map::new();
        block.insert("flavor".to_owned(), json!("com.superlogical.terminal.shell"));
        if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            block.insert("options".to_owned(), json!({ "cwd": dir }));
        }
        let layout = json!({ "block": Value::Object(block) });

        let (resp, actual_mode) = match mode {
            RexAddMode::Window => (
                client
                    .call(
                        "session.new_window",
                        json!({
                            "session_id": session,
                            "layout": layout,
                            "focus": true,
                        }),
                        REX_RPC_TIMEOUT,
                    )
                    .await
                    .context("create new Rex window")?,
                RexAddMode::Window,
            ),
            RexAddMode::SplitRight | RexAddMode::SplitDown => {
                let direction = match mode {
                    RexAddMode::SplitDown => "vertical",
                    RexAddMode::SplitRight | RexAddMode::Window => "horizontal",
                };
                let mut split_req = serde_json::Map::new();
                split_req.insert("session_id".to_owned(), json!(session));
                if let Some(anchor) = anchor_block.map(str::trim).filter(|s| !s.is_empty()) {
                    split_req.insert("anchor_id".to_owned(), json!(anchor));
                }
                split_req.insert("direction".to_owned(), json!(direction));
                split_req.insert("side".to_owned(), json!("after"));
                split_req.insert("layout".to_owned(), layout.clone());
                split_req.insert("focus".to_owned(), json!(true));

                match client.call("session.new_split", Value::Object(split_req), REX_RPC_TIMEOUT).await {
                    Ok(val) => (val, mode),
                    Err(_) => (
                        client
                            .call(
                                "session.new_window",
                                json!({
                                    "session_id": session,
                                    "layout": layout,
                                    "focus": true,
                                }),
                                REX_RPC_TIMEOUT,
                            )
                            .await
                            .context("create new Rex pane")?,
                        RexAddMode::Window,
                    ),
                }
            }
        };

        let block_id = resp["block_ids"]
            .as_array()
            .and_then(|ids| ids.first())
            .and_then(|id| id.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex returned no block_id for new pane"))?
            .to_owned();

        let session_label = client
            .call("session.list", json!({}), Duration::from_secs(3))
            .await
            .ok()
            .and_then(|list| {
                list["sessions"]
                    .as_array()?
                    .iter()
                    .find(|s| s["session_id"].as_str() == Some(session))
                    .and_then(|s| s["label"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| session.to_owned());

        let _ = self.pane_events.send((cfg.id.clone(), session.to_owned(), block_id.clone()));
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": session,
            "session_label": session_label,
            "block_id": block_id,
            "block_label": "shell",
            "add_mode": actual_mode,
            "watching_status": false,
            "client_label": active_label,
        }))
    }

    /// Moves the split divider between two blocks inside a Rex window (`session.resize_pane`).
    pub(in crate::host) async fn resize_split(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        before_block: &str,
        after_block: &str,
        direction: RexSplitDirection,
        ratio: f32,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        let ratio = ratio.clamp(0.05, 0.95);
        client
            .call(
                "session.resize_pane",
                json!({
                    "session_id": session,
                    "direction": direction.as_rex_str(),
                    "before_block_id": before_block,
                    "after_block_id": after_block,
                    "ratio": ratio,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("resize Rex split")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Moves a block into a new split beside an anchor block (`session.move_block`).
    pub(in crate::host) async fn move_pane(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: &str,
        anchor_block: &str,
        direction: RexSplitDirection,
        side: RexSplitSide,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.move_block",
                json!({
                    "session_id": session,
                    "block_id": block,
                    "anchor_block_id": anchor_block,
                    "direction": direction.as_rex_str(),
                    "side": side.as_rex_str(),
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("move Rex pane")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Swaps the places of two blocks in a Rex session (`session.swap_blocks`).
    pub(in crate::host) async fn swap_panes(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: &str,
        other_block: &str,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.swap_blocks",
                json!({
                    "session_id": session,
                    "block_id": block,
                    "other_block_id": other_block,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("swap Rex panes")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Zooms or restores a block inside its Rex window (`session.zoom_block`).
    pub(in crate::host) async fn zoom_pane(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: &str,
        zoom: Option<bool>,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        let mut payload = serde_json::Map::new();
        payload.insert("session_id".to_owned(), json!(session));
        payload.insert("block_id".to_owned(), json!(block));
        if let Some(zoom) = zoom {
            payload.insert("zoom".to_owned(), json!(zoom));
        }
        let resp = client
            .call("session.zoom_block", Value::Object(payload), REX_RPC_TIMEOUT)
            .await
            .context("zoom Rex pane")?;
        self.schedule_list_refresh();
        Ok(resp)
    }

    /// Moves a tiled block into a new floating layer (`session.float_block`).
    pub(in crate::host) async fn float_pane(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: &str,
        bounds: [f32; 4],
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        let bounds = clamp_floating_bounds(bounds);
        let resp = client
            .call(
                "session.float_block",
                json!({
                    "session_id": session,
                    "block_id": block,
                    "bounds": bounds,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("float Rex pane")?;
        self.schedule_list_refresh();
        Ok(resp)
    }

    /// Moves or resizes a floating layer (`session.resize_layer`).
    pub(in crate::host) async fn resize_layer(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        layer_id: &str,
        bounds: [f32; 4],
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        let bounds = clamp_floating_bounds(bounds);
        client
            .call(
                "session.resize_layer",
                json!({
                    "session_id": session,
                    "layer_id": layer_id,
                    "bounds": bounds,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("resize Rex floating layer")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Raises a floating layer to the front of its window (`session.raise_layer`).
    pub(in crate::host) async fn raise_layer(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        layer_id: &str,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.raise_layer",
                json!({
                    "session_id": session,
                    "layer_id": layer_id,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("raise Rex floating layer")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Minimizes or restores a floating layer (`session.set_layer_state`).
    pub(in crate::host) async fn set_layer_state(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        layer_id: &str,
        minimized: bool,
        focus: bool,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.set_layer_state",
                json!({
                    "session_id": session,
                    "layer_id": layer_id,
                    "state": if minimized { "minimized" } else { "normal" },
                    "focus": focus,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("update Rex floating layer state")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Focuses a block and activates its window on the Rex server (`session.focus_block`).
    pub(in crate::host) async fn focus_pane(self: &Arc<Self>, host: &str, session: &str, block: &str) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.focus_block",
                json!({
                    "session_id": session,
                    "block_id": block,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("focus Rex pane")?;
        self.schedule_list_refresh();
        Ok(Value::Null)
    }

    /// Closes a window and every block in it (`session.close_window`).
    pub(in crate::host) async fn close_window(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        window: &str,
    ) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.close_window",
                json!({
                    "session_id": session,
                    "window_id": window,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("close Rex window")?;
        self.schedule_list_refresh();
        Ok(json!({
            "host_id": cfg.id,
            "session_id": session,
            "window_id": window,
        }))
    }

    /// Closes a terminal block inside a Rex session (`block.close`).
    pub(in crate::host) async fn close_pane(self: &Arc<Self>, host: &str, session: &str, block: &str) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        client
            .call(
                "block.close",
                json!({
                    "session_id": session,
                    "block_id": block,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("close Rex pane")?;

        self.remove_blocked_block(&cfg.id, session, block);
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "session_id": session,
            "block_id": block,
        }))
    }

    /// Renames a Rex session via `session.set_label`. An empty label clears the custom name so
    /// the Rex server assigns its default generated name.
    pub(in crate::host) async fn rename_session(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        label: &str,
    ) -> Result<Value> {
        let trimmed = label.trim();
        if trimmed.chars().count() > MAX_REX_SESSION_LABEL_CHARS {
            bail!("Rex session name must be {MAX_REX_SESSION_LABEL_CHARS} characters or fewer.");
        }
        if trimmed.chars().any(char::is_control) {
            bail!("Rex session name cannot contain control characters.");
        }
        let (cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.set_label",
                json!({
                    "session_id": session,
                    "label": trimmed,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("rename Rex session")?;
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "session_id": session,
            "label": trimmed,
        }))
    }

    /// Destroys a Rex session and all of its windows and panes (`session.destroy`).
    pub(in crate::host) async fn delete_session(self: &Arc<Self>, host: &str, session: &str) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.destroy",
                json!({
                    "session_id": session,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("delete Rex session")?;

        self.remove_blocked_session(&cfg.id, session);
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "session_id": session,
        }))
    }

    /// Reads screen/scrollback text plus live metadata (title, pwd, OSC 7501 status) from a Rex
    /// terminal block as a typed [`RexPaneSnapshot`]. When `include_output` is `false` (used during
    /// healthy live-stream metadata polls), skips `com.superlogical.terminal.format` to avoid
    /// repeatedly pulling full screen dumps over the control socket.
    pub(in crate::host) async fn read_snapshot_with_mode(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
        include_output: bool,
    ) -> Result<RexPaneSnapshot> {
        let (cfg, client) = self.connected_client(host)?;
        let (session_id, session_label, block_id, block_label) = match block {
            Some(blk) if session.starts_with("session:") && blk.starts_with("block:") => {
                (session.to_owned(), String::new(), blk.to_owned(), String::new())
            }
            _ => {
                let target = resolve_rex_block(&client, session, block).await?;
                (target.session_id, target.session_label, target.block_id, target.block_label)
            }
        };
        let max_lines = lines.unwrap_or(DEFAULT_REX_READ_LINES).clamp(1, MAX_REX_READ_LINES);

        let (tail, meta) = if include_output {
            let (fmt_res, meta) = tokio::join!(
                client.call(
                    "com.superlogical.terminal.format",
                    json!({
                        "session_id": session_id,
                        "block_id": block_id,
                        "args": {
                            "format": "text",
                            "trim": true,
                            "unwrap": true,
                        },
                    }),
                    REX_RPC_TIMEOUT,
                ),
                fetch_terminal_meta(&client, &session_id, &block_id),
            );
            let fmt_resp = fmt_res.context("read Rex terminal output")?;
            let raw_text = fmt_resp["content"].as_str().unwrap_or_default();
            (tail_lines(raw_text, max_lines), meta)
        } else {
            let meta = fetch_terminal_meta(&client, &session_id, &block_id).await;
            if !meta.any_succeeded {
                bail!("failed to read Rex terminal metadata");
            }
            (String::new(), meta)
        };

        Ok(RexPaneSnapshot {
            host_id: cfg.id,
            host: cfg.label,
            session_id,
            session_label,
            block_id,
            block_label,
            title: meta.title,
            pwd: meta.pwd,
            program_state: meta.program_state,
            program_kind: meta.program_kind,
            program_detail: meta.program_detail,
            process: meta.process,
            process_ancestors: meta.process_ancestors,
            output: tail,
        })
    }

    /// Reads screen/scrollback text plus live metadata (title, pwd, OSC 7501 status) from a Rex
    /// terminal block as a typed [`RexPaneSnapshot`].
    pub(in crate::host) async fn read_snapshot(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
    ) -> Result<RexPaneSnapshot> {
        self.read_snapshot_with_mode(host, session, block, lines, true).await
    }

    /// Reads screen/scrollback text plus live metadata (title, pwd, OSC 7501 status) from a Rex
    /// terminal block.
    pub(in crate::host) async fn read(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
    ) -> Result<Value> {
        let snap = self.read_snapshot(host, session, block, lines).await?;
        Ok(serde_json::to_value(snap)?)
    }

    /// Writes raw interactive keystrokes/bytes straight to a Rex terminal block without a
    /// `session.list` lookup, serializing per-block `com.superlogical.terminal.write` RPCs in
    /// strict FIFO order on the live control WebSocket.
    pub(in crate::host) fn write_raw(&self, host: &str, session_id: &str, block_id: &str, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let (cfg, client) = self.connected_client(host)?;
        client.write_terminal(session_id, block_id, data)?;
        let _ = self.pane_events.send((cfg.id, session_id.to_owned(), block_id.to_owned()));
        Ok(())
    }

    /// Requests a new column/row size for a Rex terminal block on the live control WebSocket and
    /// records the owning watcher on [`RexStreamHub`] so departing watchers auto-fit whoever stays.
    pub(in crate::host) fn resize_from(
        &self,
        host: &str,
        session_id: &str,
        block_id: &str,
        cols: u16,
        rows: u16,
        watcher_id: Option<u64>,
    ) -> Result<()> {
        if cols == 0 || rows == 0 {
            return Ok(());
        }
        let key = self.watch_key(host, session_id, Some(block_id));
        if self.stream_hub().is_already_sized(&key, watcher_id, (cols, rows)) {
            self.stream_hub().record_resize(&key, watcher_id, (cols, rows));
            return Ok(());
        }
        self.resize(host, session_id, block_id, cols, rows)?;
        self.stream_hub().record_resize(&key, watcher_id, (cols, rows));
        Ok(())
    }

    /// Requests a new column/row size for a Rex terminal block on the live control WebSocket.
    ///
    /// Rex applies a terminal resize only for the client that owns the block (or when no client
    /// does) and otherwise just records it as that client's desired size. Blocks the native Rex
    /// app created or focused are owned by it, so a resize from Icebow would silently do nothing:
    /// the pane stays clipped at the other client's width and never reflows. Icebow only resizes
    /// when its viewport has sizing intent (layout of the active pane, divider drag, focus, input
    /// or the Fit chip), so it first takes ownership (`session.own_block`, `take`) on the same
    /// FIFO connection, then the resize applies at once.
    pub(in crate::host) fn resize(
        &self,
        host: &str,
        session_id: &str,
        block_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<()> {
        if cols == 0 || rows == 0 {
            return Ok(());
        }
        let (cfg, client) = self.connected_client(host)?;
        client.fire(
            "session.own_block",
            json!({
                "session_id": session_id,
                "block_ids": [block_id],
                "mode": "take",
            }),
        )?;
        client.fire(
            "com.superlogical.terminal.resize",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "args": {
                    "columns": cols,
                    "rows": rows,
                },
            }),
        )?;
        let _ = self.resize_events.send((cfg.id, session_id.to_owned(), block_id.to_owned()));
        Ok(())
    }

    /// Opens a real-time `rex.data.terminal.v1` binary stream (`/api/data`) for one Rex terminal block.
    pub(in crate::host) async fn open_terminal_stream(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
    ) -> Result<RexLiveStream> {
        let (entry, client, data_target) = self.connected_client_with_target(host)?;
        let (session_id, block_id) = match block {
            Some(blk) if session.starts_with("session:") && blk.starts_with("block:") => {
                (session.to_owned(), blk.to_owned())
            }
            _ => {
                let target = resolve_rex_block(&client, session, block).await?;
                (target.session_id, target.block_id)
            }
        };

        // `data.connect` requires an explicit session attachment (`session.attach_all` alone is not enough),
        // cached per-session on `RexClient` so multi-pane sessions only pay one attach round-trip.
        client.ensure_session_attached(&session_id).await;

        let ticket_resp = client
            .call(
                "data.connect",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "data_ref_id": "terminal",
                    "subprotocol": REX_TERMINAL_SUBPROTOCOL,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("request Rex terminal data ticket")?;
        let ticket_str = ticket_resp["ticket"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex data.connect returned no ticket"))?;
        let ticket = decode_ticket(ticket_str)?;

        let stream = dial_data_hello(&self.tsnet, &data_target, ticket).await?;
        Ok(RexLiveStream { host_id: entry.id, session_id, block_id, target: data_target, stream })
    }

    /// Resumes a previously dropped `rex.data.terminal.v1` data stream from `bytes_received`.
    pub(in crate::host) async fn resume_terminal_stream(
        self: &Arc<Self>,
        host_id: String,
        session_id: String,
        block_id: String,
        target: RexDataTarget,
        reconnect_token: [u8; 16],
        bytes_received: u64,
    ) -> Result<RexLiveStream> {
        let stream = dial_data_resume(&self.tsnet, &target, reconnect_token, bytes_received).await?;
        Ok(RexLiveStream { host_id, session_id, block_id, target, stream })
    }

    /// Fallback snapshot formatted with VT escape sequences (`format: "vt"`) when `/api/data` is unavailable.
    pub(in crate::host) async fn read_vt_fallback(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
    ) -> Result<(String, String, String, Vec<u8>)> {
        let (cfg, client) = self.connected_client(host)?;
        let target = resolve_rex_block(&client, session, block).await?;
        let resp = client
            .call(
                "com.superlogical.terminal.format",
                json!({
                    "session_id": target.session_id,
                    "block_id": target.block_id,
                    "args": {
                        "format": "vt",
                        "trim": false,
                        "unwrap": false,
                    },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("read Rex terminal VT snapshot")?;
        let content = resp["content"].as_str().unwrap_or_default().as_bytes().to_vec();
        Ok((cfg.id, target.session_id, target.block_id, content))
    }
}

fn clamp_floating_bounds([x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let w = if w.is_finite() { w.clamp(0.15, 1.0) } else { 0.70 };
    let h = if h.is_finite() { h.clamp(0.15, 1.0) } else { 0.72 };
    let x = if x.is_finite() { x.clamp(0.0, (1.0 - w).max(0.0)) } else { 0.15 };
    let y = if y.is_finite() { y.clamp(0.0, (1.0 - h).max(0.0)) } else { 0.12 };
    [x, y, w, h]
}

async fn write_terminal_message(
    client: &RexClient,
    session_id: &str,
    block_id: &str,
    text: &str,
    submit: bool,
) -> Result<(u64, bool)> {
    let (payload, send_enter) = encode_terminal_input(text, submit);
    let mut bytes_written = 0u64;
    if !payload.is_empty() {
        let write_resp = client
            .call(
                "com.superlogical.terminal.write",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "args": { "data": payload },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("write message to Rex terminal")?;
        bytes_written += write_resp["bytes_written"].as_u64().unwrap_or(payload.len() as u64);
    }
    if send_enter {
        if !payload.is_empty() {
            tokio::time::sleep(REX_SUBMIT_PAUSE).await;
        }
        let enter_resp = client
            .call(
                "com.superlogical.terminal.write",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "args": { "data": "\r" },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("send Enter to Rex terminal")?;
        bytes_written += enter_resp["bytes_written"].as_u64().unwrap_or(1);
    }
    Ok((bytes_written, send_enter))
}

/// Active live `rex.data.terminal.v1` stream for a watched Rex terminal block.
pub(crate) struct RexLiveStream {
    pub host_id: String,
    pub session_id: String,
    pub block_id: String,
    pub target: RexDataTarget,
    stream: RexTerminalStream<BoxedRexStream>,
}

impl RexLiveStream {
    pub(crate) fn channel_nonce(&self) -> u64 {
        self.stream.channel_nonce()
    }
}

impl RexChunkStream for RexLiveStream {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>>> {
        Box::pin(self.stream.next_chunk())
    }

    fn bytes_received(&self) -> u64 {
        self.stream.bytes_received()
    }

    fn reconnect_token(&self) -> [u8; 16] {
        self.stream.reconnect_token()
    }
}

/// The hub opens terminals through the bridge, and holds it weakly: the bridge keeps the hub.
impl RexStreamBackend for Weak<RexBridge> {
    fn open_stream(&self, key: RexBlockKey) -> BoxFuture<'static, Result<OpenedStream>> {
        let bridge = self.clone();
        Box::pin(async move {
            let Some(bridge) = bridge.upgrade() else {
                bail!("Rex bridge shut down");
            };
            let blk = (!key.2.is_empty()).then_some(key.2.as_str());
            let live = bridge.open_terminal_stream(&key.0, &key.1, blk).await?;
            Ok(OpenedStream {
                host_id: live.host_id.clone(),
                session_id: live.session_id.clone(),
                block_id: live.block_id.clone(),
                target: live.target.clone(),
                nonce: live.channel_nonce(),
                stream: Box::new(live),
            })
        })
    }

    fn resume_stream(
        &self,
        key: RexBlockKey,
        target: RexDataTarget,
        reconnect_token: [u8; 16],
        bytes_received: u64,
    ) -> BoxFuture<'static, Result<OpenedStream>> {
        let bridge = self.clone();
        Box::pin(async move {
            let Some(bridge) = bridge.upgrade() else {
                bail!("Rex bridge shut down");
            };
            let live =
                bridge.resume_terminal_stream(key.0, key.1, key.2, target, reconnect_token, bytes_received).await?;
            Ok(OpenedStream {
                host_id: live.host_id.clone(),
                session_id: live.session_id.clone(),
                block_id: live.block_id.clone(),
                target: live.target.clone(),
                nonce: live.channel_nonce(),
                stream: Box::new(live),
            })
        })
    }

    fn read_vt_fallback(&self, key: RexBlockKey) -> BoxFuture<'static, Result<(RexBlockKey, Vec<u8>)>> {
        let bridge = self.clone();
        Box::pin(async move {
            let Some(bridge) = bridge.upgrade() else {
                bail!("Rex bridge shut down");
            };
            let blk = (!key.2.is_empty()).then_some(key.2.as_str());
            let (h_id, s_id, b_id, vt) = bridge.read_vt_fallback(&key.0, &key.1, blk).await?;
            Ok(((h_id, s_id, b_id), vt))
        })
    }

    fn resize(&self, key: &RexBlockKey, cols: u16, rows: u16) -> Result<()> {
        let Some(bridge) = self.upgrade() else {
            return Ok(());
        };
        bridge.resize(&key.0, &key.1, &key.2, cols, rows)
    }

    fn is_host_paused(&self, host: &str) -> bool {
        let Some(bridge) = self.upgrade() else {
            return true;
        };
        bridge.is_host_paused(host)
    }
}
