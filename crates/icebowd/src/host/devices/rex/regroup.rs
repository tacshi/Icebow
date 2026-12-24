//! Moves panes across Rex windows: a whole window into a split of another one, and a split pane
//! out into a window of its own.
//!
//! Rex only moves one block at a time (`session.move_block`), so both are played as a short series
//! of calls. The window a block leaves closes by itself once its last block is gone.

use std::{collections::HashSet, sync::Arc};

use anyhow::{Context, Result, bail};
use icebow_proto::{RexLayoutNode, RexSplitDirection, RexSplitSide, RexWindowInfo};
use serde_json::{Value, json};

use super::{REX_RPC_TIMEOUT, RexBridge, client::RexClient, query::parse_session_view};

impl RexBridge {
    /// Moves every pane of the window holding `block` into a split beside `anchor_block`.
    pub(in crate::host) async fn merge_window(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: &str,
        anchor_block: &str,
        direction: RexSplitDirection,
        side: RexSplitSide,
    ) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        let beside = BlockMove { block, anchor: anchor_block, direction, side, ratio: 0.5 };
        let merged = merge(&client, session, beside).await.context("move Rex tab into a split");
        // A series cut short still moved something, so the list is read again either way.
        self.schedule_list_refresh();
        merged.map(|()| Value::Null)
    }

    /// Moves `block` out of its split into a window of its own.
    pub(in crate::host) async fn break_pane(self: &Arc<Self>, host: &str, session: &str, block: &str) -> Result<Value> {
        let (_cfg, client) = self.connected_client(host)?;
        let broken = break_out(&client, session, block).await.context("move Rex pane to a new tab");
        self.schedule_list_refresh();
        broken.map(|()| Value::Null)
    }
}

/// One `session.move_block`: `block` lands on `side` of `anchor`, in a new split of that pane.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BlockMove<'a> {
    block: &'a str,
    anchor: &'a str,
    direction: RexSplitDirection,
    side: RexSplitSide,
    ratio: f32,
}

impl BlockMove<'_> {
    async fn play(self, client: &RexClient, session: &str) -> Result<()> {
        let payload = json!({
            "session_id": session,
            "block_id": self.block,
            "anchor_block_id": self.anchor,
            "direction": self.direction.as_rex_str(),
            "side": self.side.as_rex_str(),
            "ratio": self.ratio,
        });
        client.call("session.move_block", payload, REX_RPC_TIMEOUT).await.map(drop)
    }
}

/// The moves that rebuild the inside of `tree`, in order, once its first block stands where the
/// whole tree should be: each split is cut from the outside in, so a block that stands for a
/// subtree is divided only after that subtree has its full share.
fn unfold<'a>(tree: &'a RexLayoutNode, moves: &mut Vec<BlockMove<'a>>) {
    let RexLayoutNode::Split { direction, ratio, before, after, .. } = tree else { return };
    moves.push(BlockMove {
        block: first_block(after),
        anchor: first_block(before),
        direction: *direction,
        side: RexSplitSide::After,
        ratio: *ratio,
    });
    unfold(before, moves);
    unfold(after, moves);
}

fn first_block(tree: &RexLayoutNode) -> &str {
    match tree {
        RexLayoutNode::Block { block_id } => block_id,
        RexLayoutNode::Split { before, .. } => first_block(before),
    }
}

async fn windows(client: &RexClient, session: &str) -> Result<Vec<RexWindowInfo>> {
    let view = client.call("session.view", json!({ "session_id": session }), REX_RPC_TIMEOUT).await?;
    Ok(parse_session_view(&view, &HashSet::new()).1)
}

async fn merge(client: &RexClient, session: &str, beside: BlockMove<'_>) -> Result<()> {
    let windows = windows(client, session).await?;
    let holding = |block: &str| windows.iter().find(|w| w.block_ids.iter().any(|id| id == block));
    let Some(target) = holding(beside.anchor) else { bail!("The pane it was dropped on is gone") };
    let Some(source) = holding(beside.block) else { bail!("This tab is gone") };
    if source.window_id == target.window_id {
        bail!("Both panes are already in one tab");
    }
    if let Some(zoomed) = &target.zoomed_block_id {
        let restore = json!({ "session_id": session, "block_id": zoomed, "zoom": false });
        client.call("session.zoom_block", restore, REX_RPC_TIMEOUT).await?;
    }

    let mut moves = Vec::new();
    if let Some(tree) = &source.layout {
        moves.push(BlockMove { block: first_block(tree), ..beside });
        unfold(tree, &mut moves);
    }
    for step in moves {
        step.play(client, session).await?;
    }
    // A floating layer cannot change windows whole: its first block is tiled in the new window,
    // floated there at the old place, and the rest of the layer follows it.
    for layer in &source.floating_layers {
        let Some(tree) = &layer.layout else { continue };
        let first = first_block(tree);
        BlockMove { block: first, ..beside }.play(client, session).await?;
        let float = json!({ "session_id": session, "block_id": first, "bounds": layer.bounds });
        client.call("session.float_block", float, REX_RPC_TIMEOUT).await?;
        let mut inside = Vec::new();
        unfold(tree, &mut inside);
        for step in inside {
            step.play(client, session).await?;
        }
    }
    focus(client, session, source.focused_block_id.as_deref().unwrap_or(beside.block)).await
}

/// Rex has no call that puts an existing block in a new window: `session.new_window` always starts
/// a block. So the window opens around a stand-in shell, the pane moves in beside it, and the
/// stand-in closes, which leaves the pane alone in the window.
async fn break_out(client: &RexClient, session: &str, block: &str) -> Result<()> {
    let open = json!({
        "session_id": session,
        "layout": { "block": { "flavor": "com.superlogical.terminal.shell" } },
        "focus": false,
    });
    let opened = client.call("session.new_window", open, REX_RPC_TIMEOUT).await?;
    let Some(stand_in) = opened["block_ids"][0].as_str() else { bail!("Rex returned no block for the new tab") };

    let beside = BlockMove {
        block,
        anchor: stand_in,
        direction: RexSplitDirection::Horizontal,
        side: RexSplitSide::Before,
        ratio: 0.5,
    };
    let moved = beside.play(client, session).await;
    // Closed whether or not the pane arrived, so a refused move leaves no stray tab behind.
    let close = json!({ "session_id": session, "block_id": stand_in });
    let closed = client.call("block.close", close, REX_RPC_TIMEOUT).await;
    moved?;
    closed?;
    focus(client, session, block).await
}

async fn focus(client: &RexClient, session: &str, block: &str) -> Result<()> {
    let payload = json!({ "session_id": session, "block_id": block });
    client.call("session.focus_block", payload, REX_RPC_TIMEOUT).await.map(drop)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
        http::header::{HeaderValue, SEC_WEBSOCKET_PROTOCOL},
    };

    use super::*;
    use crate::host::devices::rex::client::{PerformHandler, RexPerformReply};

    type Calls = Arc<Mutex<Vec<(String, Value)>>>;

    /// A Rex server that answers from `answer` and keeps every session and block call it was sent.
    #[allow(clippy::result_large_err)]
    async fn server(answer: fn(&str, &Value) -> Result<Value, &'static str>) -> (RexClient, Calls) {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let calls = Calls::default();
        let heard = calls.clone();
        tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_hdr_async(server_io, |_: &Request, mut resp: Response| {
                resp.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("rex.control.v1"));
                Ok(resp)
            })
            .await
            .unwrap();
            let welcome = json!({ "type": "welcome", "protocol": "rex.control.v1", "client": { "id": "c1" } });
            ws.send(Message::Text(welcome.to_string().into())).await.unwrap();
            while let Some(Ok(message)) = ws.next().await {
                let Message::Text(text) = message else { continue };
                let request: Value = serde_json::from_str(&text).unwrap();
                if request["type"] != "request" {
                    continue;
                }
                let (method, payload) = (request["method"].as_str().unwrap(), &request["payload"]);
                if method.starts_with("block.") || (method.starts_with("session.") && method != "session.attach_all") {
                    heard.lock().unwrap().push((method.to_owned(), payload.clone()));
                }
                let reply = match answer(method, payload) {
                    Ok(payload) => json!({ "type": "response", "id": request["id"], "payload": payload }),
                    Err(why) => {
                        json!({ "type": "response", "id": request["id"], "error": { "code": "conflict", "message": why } })
                    }
                };
                if ws.send(Message::Text(reply.to_string().into())).await.is_err() {
                    break;
                }
            }
        });
        let on_perform: PerformHandler = Arc::new(|_| Box::pin(async { RexPerformReply::Ok(json!({})) }));
        let (client, _io) = RexClient::connect_plain(
            client_io,
            "127.0.0.1",
            0,
            "icebow",
            "icebow",
            None,
            on_perform,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        (client, calls)
    }

    fn moves(calls: &Calls) -> Vec<String> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        calls
            .lock()
            .unwrap()
            .iter()
            .map(|(method, p)| match method.as_str() {
                "session.move_block" => format!(
                    "move {} {} {} {} {:.1}",
                    text(&p["block_id"]),
                    text(&p["side"]),
                    text(&p["anchor_block_id"]),
                    text(&p["direction"]),
                    p["ratio"].as_f64().unwrap()
                ),
                other => format!("{other} {}", text(&p["block_id"])).trim_end().to_owned(),
            })
            .collect()
    }

    fn block(id: &str) -> Value {
        json!({ "block_id": id })
    }

    fn split(direction: &str, ratio: f32, before: Value, after: Value) -> Value {
        json!({ "split": { "direction": direction, "ratio": ratio, "before": before, "after": after } })
    }

    #[tokio::test]
    async fn merging_a_window_rebuilds_its_splits_and_floating_panes_beside_the_anchor() {
        let (client, calls) = server(|method, _| {
            Ok(match method {
                "session.view" => json!({
                    "windows": [
                        {
                            "window_id": "w1",
                            "tiled_zoomed_block_id": "a",
                            "layers": [{ "kind": "tiled", "layout": split("horizontal", 0.5, block("a"), block("z")) }],
                        },
                        {
                            "window_id": "w2",
                            "focused_block_id": "d",
                            "layers": [
                                {
                                    "kind": "tiled",
                                    "layout": split(
                                        "vertical",
                                        0.3,
                                        split("horizontal", 0.6, block("b"), block("c")),
                                        block("d"),
                                    ),
                                },
                                { "kind": "floating", "layer_id": "l1", "bounds": [0.1, 0.1, 0.5, 0.5], "layout": block("e") },
                            ],
                        },
                    ],
                }),
                _ => json!({}),
            })
        })
        .await;
        let beside = BlockMove {
            block: "c",
            anchor: "a",
            direction: RexSplitDirection::Horizontal,
            side: RexSplitSide::Before,
            ratio: 0.5,
        };
        merge(&client, "s1", beside).await.unwrap();
        assert_eq!(
            moves(&calls),
            [
                "session.view",
                "session.zoom_block a",
                "move b before a horizontal 0.5",
                "move d after b vertical 0.3",
                "move c after b horizontal 0.6",
                "move e before a horizontal 0.5",
                "session.float_block e",
                "session.focus_block d",
            ]
        );
    }

    #[tokio::test]
    async fn breaking_a_pane_out_leaves_it_alone_in_the_new_window() {
        let (client, calls) = server(|method, _| {
            Ok(if method == "session.new_window" { json!({ "block_ids": ["stand-in"] }) } else { json!({}) })
        })
        .await;
        break_out(&client, "s1", "b").await.unwrap();
        assert_eq!(
            moves(&calls),
            [
                "session.new_window",
                "move b before stand-in horizontal 0.5",
                "block.close stand-in",
                "session.focus_block b",
            ]
        );
    }

    #[tokio::test]
    async fn a_refused_move_still_closes_the_stand_in() {
        let (client, calls) = server(|method, _| match method {
            "session.new_window" => Ok(json!({ "block_ids": ["stand-in"] })),
            "session.move_block" => Err("window is full"),
            _ => Ok(json!({})),
        })
        .await;
        assert!(break_out(&client, "s1", "b").await.is_err());
        assert_eq!(moves(&calls).last().map(String::as_str), Some("block.close stand-in"));
    }
}
