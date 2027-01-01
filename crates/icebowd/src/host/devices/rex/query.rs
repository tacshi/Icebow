//! Read-only Rex session/block discovery and metadata resolution over `rex.control.v1`.

use std::{collections::HashSet, time::Duration};

use anyhow::{Context, Result, bail};
use futures_util::{StreamExt, stream};
use icebow_proto::{
    RexBlockInfo, RexFloatingLayerInfo, RexLayoutNode, RexSessionInfo, RexSplitDirection, RexWindowInfo,
};
use serde_json::{Value, json};

use super::{REX_RPC_TIMEOUT, client::RexClient};

const SESSION_FETCH_CONCURRENCY: usize = 6;
const BLOCK_META_CONCURRENCY: usize = 12;

pub(super) struct ResolvedBlock {
    pub(super) session_id: String,
    pub(super) session_label: String,
    pub(super) block_id: String,
    pub(super) block_label: String,
}

pub(super) struct TerminalMeta {
    pub(super) title: Option<String>,
    pub(super) pwd: Option<String>,
    pub(super) program_state: Option<String>,
    pub(super) program_kind: Option<String>,
    pub(super) program_detail: Option<String>,
    pub(super) process: Option<String>,
    pub(super) process_ancestors: Vec<String>,
    pub(super) any_succeeded: bool,
}

pub(super) async fn fetch_rex_sessions(client: &RexClient) -> Result<Vec<RexSessionInfo>> {
    let list_val = client.call("session.list", json!({}), REX_RPC_TIMEOUT).await?;
    let raw_sessions: Vec<(usize, String, String)> = list_val["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(idx, raw)| {
            let session_id = raw["session_id"].as_str()?.to_owned();
            let label = raw["label"].as_str().unwrap_or_default().to_owned();
            Some((idx, session_id, label))
        })
        .collect();

    let mut indexed_sessions: Vec<(usize, RexSessionInfo)> = stream::iter(raw_sessions)
        .map(|(sess_idx, session_id, label)| async move {
            let (blocks_res, view_res) = tokio::join!(
                client.call("session.list_blocks", json!({ "session_id": session_id }), REX_RPC_TIMEOUT),
                client.call("session.view", json!({ "session_id": session_id }), REX_RPC_TIMEOUT),
            );
            let blocks_val = blocks_res.unwrap_or_else(|_| json!({ "blocks": [] }));

            let mut raw_blocks = Vec::new();
            let mut terminal_ids = HashSet::new();
            for (blk_idx, blk) in blocks_val["blocks"].as_array().into_iter().flatten().enumerate() {
                let Some(block_id) = blk["block_id"].as_str().map(str::to_owned) else {
                    continue;
                };
                let block_label = blk["label"].as_str().unwrap_or_default().to_owned();
                let creator_name = blk["creator_name"].as_str().unwrap_or_default().to_owned();
                if creator_name == "com.superlogical.terminal" {
                    terminal_ids.insert(block_id.clone());
                }
                raw_blocks.push((blk_idx, block_id, block_label, creator_name));
            }

            let sid_ref = session_id.as_str();
            let mut indexed_blocks: Vec<(usize, RexBlockInfo)> = stream::iter(raw_blocks)
                .map(|(blk_idx, block_id, block_label, creator_name)| async move {
                    let meta = if creator_name == "com.superlogical.terminal" {
                        fetch_terminal_meta(client, sid_ref, &block_id).await
                    } else {
                        TerminalMeta {
                            title: None,
                            pwd: None,
                            program_state: None,
                            program_kind: None,
                            program_detail: None,
                            process: None,
                            process_ancestors: Vec::new(),
                            any_succeeded: false,
                        }
                    };
                    (
                        blk_idx,
                        RexBlockInfo {
                            block_id,
                            label: block_label,
                            creator_name,
                            title: meta.title,
                            pwd: meta.pwd,
                            program_state: meta.program_state,
                            program_kind: meta.program_kind,
                            program_detail: meta.program_detail,
                            process: meta.process,
                            process_ancestors: meta.process_ancestors,
                        },
                    )
                })
                .buffer_unordered(BLOCK_META_CONCURRENCY)
                .collect()
                .await;
            indexed_blocks.sort_by_key(|(idx, _)| *idx);
            let blocks: Vec<RexBlockInfo> = indexed_blocks.into_iter().map(|(_, b)| b).collect();

            let (active_window_id, windows) = view_res
                .ok()
                .map(|view| parse_session_view(&view, &terminal_ids))
                .unwrap_or_else(|| (None, Vec::new()));

            (sess_idx, RexSessionInfo { session_id, label, blocks, active_window_id, windows })
        })
        .buffer_unordered(SESSION_FETCH_CONCURRENCY)
        .collect()
        .await;

    indexed_sessions.sort_by_key(|(idx, _)| *idx);
    Ok(indexed_sessions.into_iter().map(|(_, s)| s).collect())
}

pub(super) fn parse_session_view(view: &Value, terminal_ids: &HashSet<String>) -> (Option<String>, Vec<RexWindowInfo>) {
    let active_window_id =
        view["active_window_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
    let mut windows = Vec::new();
    for raw_win in view["windows"].as_array().into_iter().flatten() {
        let Some(window_id) =
            raw_win["window_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
        else {
            continue;
        };
        let label = raw_win["label"].as_str().unwrap_or_default().to_owned();
        let focused_block_id =
            raw_win["focused_block_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let zoomed_block_id = raw_win["tiled_zoomed_block_id"]
            .as_str()
            .or_else(|| raw_win["zoomed_block_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let layers = raw_win["layers"].as_array();
        let tiled_layer = layers.and_then(|list| {
            list.iter()
                .find(|l| l["kind"].as_str() == Some("tiled"))
                .or_else(|| list.iter().find(|l| l["kind"].as_str() != Some("floating")))
        });

        let layout =
            tiled_layer.and_then(|layer| layer.get("layout")).and_then(|node| parse_layout_node(node, terminal_ids));

        let mut block_ids = Vec::new();
        if let Some(ref tree) = layout {
            collect_layout_block_ids(tree, &mut block_ids);
        } else if let Some(layer) = tiled_layer {
            collect_layer_fallback_block_ids(layer, terminal_ids, &mut block_ids);
        }
        let tiled_count = block_ids.len();

        let mut floating_layers = Vec::new();
        for (idx, layer) in layers.into_iter().flatten().enumerate() {
            if layer["kind"].as_str() != Some("floating") {
                continue;
            }
            let layer_layout = layer.get("layout").and_then(|node| parse_layout_node(node, terminal_ids));
            let mut layer_blocks = Vec::new();
            if let Some(ref tree) = layer_layout {
                collect_layout_block_ids(tree, &mut layer_blocks);
            } else {
                collect_layer_fallback_block_ids(layer, terminal_ids, &mut layer_blocks);
            }
            if layer_blocks.is_empty() {
                continue;
            }
            let layer_id = layer["layer_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("floating:{window_id}:{idx}"));
            let bounds = parse_layer_bounds(layer.get("bounds"));
            let minimized = layer["state"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("minimized"));
            for id in &layer_blocks {
                if !block_ids.iter().any(|existing| existing == id) {
                    block_ids.push(id.clone());
                }
            }
            floating_layers.push(RexFloatingLayerInfo {
                layer_id,
                bounds,
                minimized,
                layout: layer_layout,
                block_ids: layer_blocks,
            });
        }

        if block_ids.is_empty() {
            continue;
        }
        let focused_block_id = focused_block_id.filter(|id| block_ids.iter().any(|b| b == id));
        let zoomed_block_id = zoomed_block_id.filter(|id| block_ids[..tiled_count].iter().any(|b| b == id));

        windows.push(RexWindowInfo {
            window_id,
            label,
            focused_block_id,
            zoomed_block_id,
            layout,
            block_ids,
            floating_layers,
        });
    }
    (active_window_id, windows)
}

fn collect_layer_fallback_block_ids(layer: &Value, terminal_ids: &HashSet<String>, out: &mut Vec<String>) {
    for blk in layer["blocks"].as_array().into_iter().flatten() {
        if let Some(id) = blk["block_id"].as_str().map(str::trim).filter(|s| !s.is_empty())
            && (terminal_ids.is_empty() || terminal_ids.contains(id))
            && !out.iter().any(|existing| existing == id)
        {
            out.push(id.to_owned());
        }
    }
    if out.is_empty()
        && let Some(id) = layer["block_id"].as_str().map(str::trim).filter(|s| !s.is_empty())
        && (terminal_ids.is_empty() || terminal_ids.contains(id))
    {
        out.push(id.to_owned());
    }
}

fn parse_layer_bounds(val: Option<&Value>) -> [f32; 4] {
    let raw = val.and_then(|v| {
        if let Some(arr) = v.as_array()
            && arr.len() >= 4
        {
            return Some([
                arr[0].as_f64()? as f32,
                arr[1].as_f64()? as f32,
                arr[2].as_f64()? as f32,
                arr[3].as_f64()? as f32,
            ]);
        }
        let obj = v.as_object()?;
        let x = obj.get("x")?.as_f64()? as f32;
        let y = obj.get("y")?.as_f64()? as f32;
        let w = obj.get("w").or_else(|| obj.get("width"))?.as_f64()? as f32;
        let h = obj.get("h").or_else(|| obj.get("height"))?.as_f64()? as f32;
        Some([x, y, w, h])
    });
    let raw = raw.unwrap_or([0.15, 0.12, 0.70, 0.72]);
    icebow_proto::clamp_rex_floating_bounds(raw)
}

fn parse_layout_node(node: &Value, terminal_ids: &HashSet<String>) -> Option<RexLayoutNode> {
    if let Some(block_id) = node["block_id"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if !terminal_ids.is_empty() && !terminal_ids.contains(block_id) {
            return None;
        }
        return Some(RexLayoutNode::Block { block_id: block_id.to_owned() });
    }
    let split = node.get("split")?.as_object()?;
    let direction = match split.get("direction").and_then(Value::as_str) {
        Some("vertical") => RexSplitDirection::Vertical,
        _ => RexSplitDirection::Horizontal,
    };
    let ratio = split
        .get("ratio")
        .and_then(Value::as_f64)
        .map(|r| icebow_proto::clamp_rex_split_ratio(r as f32))
        .unwrap_or(0.5);
    let split_id = split.get("split_id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let before = split.get("before").and_then(|n| parse_layout_node(n, terminal_ids));
    let after = split.get("after").and_then(|n| parse_layout_node(n, terminal_ids));
    match (before, after) {
        (Some(before), Some(after)) => {
            Some(RexLayoutNode::Split { split_id, direction, ratio, before: Box::new(before), after: Box::new(after) })
        }
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    }
}

fn collect_layout_block_ids(node: &RexLayoutNode, out: &mut Vec<String>) {
    match node {
        RexLayoutNode::Block { block_id } => out.push(block_id.clone()),
        RexLayoutNode::Split { before, after, .. } => {
            collect_layout_block_ids(before, out);
            collect_layout_block_ids(after, out);
        }
    }
}

pub(super) async fn fetch_terminal_meta(client: &RexClient, session_id: &str, block_id: &str) -> TerminalMeta {
    let meta_timeout = Duration::from_secs(5);
    let base_req = || json!({ "session_id": session_id, "block_id": block_id, "args": {} });

    let (title_res, pwd_res, status_res, proc_res) = tokio::join!(
        client.call("com.superlogical.terminal.title", base_req(), meta_timeout),
        client.call("com.superlogical.terminal.pwd", base_req(), meta_timeout),
        client.call("com.superlogical.terminal.program_status", base_req(), meta_timeout),
        client.call("com.superlogical.terminal.process", base_req(), meta_timeout),
    );
    let any_succeeded = title_res.is_ok() || pwd_res.is_ok() || status_res.is_ok() || proc_res.is_ok();

    let title = title_res
        .ok()
        .and_then(|v| v["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned));
    let pwd = pwd_res.ok().and_then(|v| v["pwd"].as_str().map(icebow_proto::clean_rex_pwd).filter(|s| !s.is_empty()));
    let (process, process_ancestors) =
        proc_res.ok().map(|v| parse_terminal_process(&v)).unwrap_or_else(|| (None, Vec::new()));

    let (mut program_state, mut program_kind, mut program_detail) = status_res
        .ok()
        .and_then(|v| v["records"].as_array().map(|records| select_program_status(records)))
        .unwrap_or((None, None, None));

    if program_state.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("blocked"))
        && program_kind.as_deref().is_some_and(|k| k.is_empty() || k.eq_ignore_ascii_case("auth"))
    {
        let transient = if icebow_proto::notice::is_rex_transient_auth_progress(
            program_kind.as_deref(),
            program_detail.as_deref(),
            None,
        ) {
            true
        } else if let Ok(fmt) = client
            .call(
                "com.superlogical.terminal.format",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "args": { "format": "text", "trim": true, "unwrap": true },
                }),
                Duration::from_secs(2),
            )
            .await
            && let Some(content) = fmt["content"].as_str()
        {
            icebow_proto::notice::is_rex_transient_auth_progress(
                program_kind.as_deref(),
                program_detail.as_deref(),
                Some(content),
            )
        } else {
            false
        };
        if transient {
            program_state = Some("working".to_owned());
            program_kind = None;
            program_detail = None;
        }
    }

    TerminalMeta { title, pwd, program_state, program_kind, program_detail, process, process_ancestors, any_succeeded }
}

const MAX_PROCESS_ANCESTORS: usize = 6;
const MAX_PROCESS_TOKEN_LEN: usize = 64;

fn clean_process_basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if trimmed.is_empty() {
        return None;
    }
    // Strip login-shell leading dash (e.g. `-zsh`, `-/bin/zsh`).
    let unprefixed = trimmed.strip_prefix('-').unwrap_or(trimmed).trim();
    let base = unprefixed.rsplit(['/', '\\']).next().unwrap_or(unprefixed).trim();
    let base = base.strip_prefix('-').unwrap_or(base).trim();
    if base.is_empty() || base.len() > MAX_PROCESS_TOKEN_LEN {
        return None;
    }
    // Reject tokens that look like CLI flags, URLs, or key=value env assignments.
    if base.starts_with('-') || base.contains('=') || base.contains("://") {
        return None;
    }
    Some(base.to_owned())
}

fn is_wrapper_or_interpreter(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(
        stem,
        "node"
            | "nodejs"
            | "bun"
            | "deno"
            | "ruby"
            | "python"
            | "python3"
            | "python3.11"
            | "python3.12"
            | "python3.13"
            | "python3.14"
            | "perl"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "env"
            | "sudo"
            | "doas"
            | "npx"
            | "pnpm"
            | "yarn"
            | "uv"
            | "uvx"
            | "pipx"
            | "exec"
    ) || stem.starts_with("python3.")
        || stem.starts_with("ruby3.")
}

fn is_ignored_ancestor(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "login" | "rex" | "rex-server" | "rexd" | "sshd" | "systemd" | "init" | "launchd")
}

fn push_unique_token(out: &mut Vec<String>, token: String) {
    if out.len() >= MAX_PROCESS_ANCESTORS {
        return;
    }
    if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&token)) {
        out.push(token);
    }
}

fn extract_node_tokens(node: &Value) -> (Option<String>, Vec<String>) {
    if let Some(s) = node.as_str() {
        return (clean_process_basename(s), Vec::new());
    }
    let Some(obj) = node.as_object() else {
        return (None, Vec::new());
    };

    let primary = obj
        .get("name")
        .and_then(Value::as_str)
        .and_then(clean_process_basename)
        .or_else(|| obj.get("argv0").and_then(Value::as_str).and_then(clean_process_basename))
        .or_else(|| obj.get("exe").and_then(Value::as_str).and_then(clean_process_basename))
        .or_else(|| obj.get("path").and_then(Value::as_str).and_then(clean_process_basename));

    let mut hints = Vec::new();
    // Preserve `argv0` if it carries a different program name (e.g. `name = "ruby"`, `argv0 = "/opt/homebrew/Library/Homebrew/brew.rb"`).
    for field in ["argv0", "exe", "path", "command"] {
        if let Some(raw) = obj.get(field).and_then(Value::as_str) {
            // If `argv0` or `command` holds whitespace-separated words (e.g. `"npm run dev"`), inspect the leading command.
            let first_word = raw.split_whitespace().next().unwrap_or(raw);
            if let Some(tok) = clean_process_basename(first_word)
                && primary.as_deref().is_none_or(|p| !p.eq_ignore_ascii_case(&tok))
            {
                push_unique_token(&mut hints, tok);
            }
        }
    }

    // When the process is a runtime/interpreter/wrapper, pull the first non-flag script basename
    // from `argv` (or `cmdline`) without forwarding flags or arbitrary arguments.
    if primary.as_deref().is_some_and(is_wrapper_or_interpreter) {
        let mut args: Vec<&str> = Vec::new();
        if let Some(arr) = obj.get("argv").and_then(Value::as_array) {
            for item in arr.iter().skip(1) {
                if let Some(s) = item.as_str() {
                    args.push(s);
                }
            }
        } else if let Some(cmd) = obj.get("cmdline").or_else(|| obj.get("command")).and_then(Value::as_str) {
            args.extend(cmd.split_whitespace().skip(1));
        }
        for arg in args {
            let trimmed = arg.trim();
            if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('=') {
                continue;
            }
            if let Some(tok) = clean_process_basename(trimmed) {
                if primary.as_deref().is_none_or(|p| !p.eq_ignore_ascii_case(&tok)) {
                    push_unique_token(&mut hints, tok);
                }
                break;
            }
        }
    }

    (primary, hints)
}

/// Extracts `(foreground_process, safe_ancestors)` from a `com.superlogical.terminal.process`
/// response without forwarding raw paths or command-line flags/secrets.
pub(super) fn parse_terminal_process(val: &Value) -> (Option<String>, Vec<String>) {
    let fg_node = val.get("foreground").filter(|v| !v.is_null()).or_else(|| val.get("child").filter(|v| !v.is_null()));

    let (process, fg_hints) = fg_node.map(extract_node_tokens).unwrap_or((None, Vec::new()));

    let mut ancestors = Vec::new();
    for hint in fg_hints {
        if !is_ignored_ancestor(&hint) {
            push_unique_token(&mut ancestors, hint);
        }
    }

    for anc in val.get("ancestors").and_then(Value::as_array).into_iter().flatten() {
        let (name, hints) = extract_node_tokens(anc);
        for tok in name.into_iter().chain(hints) {
            if is_ignored_ancestor(&tok) {
                continue;
            }
            if process.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&tok)) {
                continue;
            }
            push_unique_token(&mut ancestors, tok);
        }
    }

    (process, ancestors)
}

fn is_root_status_record(record: &Value) -> bool {
    record.get("id").and_then(Value::as_str).map(str::trim).is_none_or(str::is_empty)
}

fn record_state_norm(record: &Value) -> Option<String> {
    record["state"].as_str().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())
}

/// Picks the most accurate OSC 7501 status record from Rex's `program_status.records` array:
/// - If the root program record is explicitly `done` or `idle`, do not let an orphaned/stale
///   child `blocked`, `error`, or `working` record override it.
/// - Otherwise prefer `blocked` (root first, else most recent), then `error`, then `working`,
///   then root, then the first available record.
/// - Falls back from `detail` -> `msg` -> `message` -> `title` so prompt context is preserved.
pub(super) fn select_program_status(records: &[Value]) -> (Option<String>, Option<String>, Option<String>) {
    let root = records.iter().find(|r| is_root_status_record(r));
    let root_finished = root.and_then(record_state_norm).is_some_and(|st| matches!(st.as_str(), "done" | "idle"));

    let chosen = if root_finished {
        root
    } else {
        records
            .iter()
            .find(|r| is_root_status_record(r) && record_state_norm(r).as_deref() == Some("blocked"))
            .or_else(|| records.iter().rev().find(|r| record_state_norm(r).as_deref() == Some("blocked")))
            .or_else(|| {
                records.iter().find(|r| is_root_status_record(r) && record_state_norm(r).as_deref() == Some("error"))
            })
            .or_else(|| records.iter().rev().find(|r| record_state_norm(r).as_deref() == Some("error")))
            .or_else(|| {
                records.iter().find(|r| is_root_status_record(r) && record_state_norm(r).as_deref() == Some("working"))
            })
            .or_else(|| records.iter().rev().find(|r| record_state_norm(r).as_deref() == Some("working")))
            .or(root)
            .or_else(|| records.first())
    };

    let Some(chosen) = chosen else {
        return (None, None, None);
    };
    let state = chosen["state"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let kind = chosen["kind"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let detail = chosen["detail"]
        .as_str()
        .or_else(|| chosen["msg"].as_str())
        .or_else(|| chosen["message"].as_str())
        .or_else(|| chosen["title"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (state, kind, detail)
}

/// The one `query` names `among` sessions or blocks: by its whole `id`, else by its label, else by
/// how its id starts. What fits several is refused with their ids, so nothing is typed into the
/// wrong terminal.
fn named<'a>(among: &[&'a Value], id: &str, query: &str) -> Result<Option<&'a Value>> {
    let id_of = |one: &Value| one[id].as_str().unwrap_or_default().to_owned();
    if let Some(exact) = among.iter().find(|one| one[id].as_str() == Some(query)) {
        return Ok(Some(exact));
    }
    let labelled = |one: &&&Value| one["label"].as_str().is_some_and(|label| label.eq_ignore_ascii_case(query));
    let begun = |one: &&&Value| one[id].as_str().is_some_and(|id| id.starts_with(query));
    let mut fits: Vec<&Value> = among.iter().filter(labelled).copied().collect();
    if fits.is_empty() || query.is_empty() {
        fits = among.iter().filter(begun).copied().collect();
    }
    match fits.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(only)),
        several => {
            let ids: Vec<String> = several.iter().map(|one| id_of(one)).collect();
            bail!("`{query}` fits more than one: {}. Give a whole id.", ids.join(", "))
        }
    }
}

pub(super) async fn resolve_rex_block(
    client: &RexClient,
    session_query: &str,
    block_query: Option<&str>,
) -> Result<ResolvedBlock> {
    let sq = session_query.trim();
    let list_val = client.call("session.list", json!({}), REX_RPC_TIMEOUT).await?;
    let sessions = list_val["sessions"].as_array().cloned().unwrap_or_default();

    let sessions: Vec<&Value> = sessions.iter().collect();
    let sess = match sessions.as_slice() {
        [only] if sq.is_empty() => only,
        _ => named(&sessions, "session_id", sq)?
            .with_context(|| format!("Rex session `{sq}` not found. Call list_rex to see available sessions."))?,
    };
    let session_id = sess["session_id"].as_str().unwrap_or_default().to_owned();
    let session_label = sess["label"].as_str().unwrap_or_default().to_owned();

    let blocks_val = client.call("session.list_blocks", json!({ "session_id": session_id }), REX_RPC_TIMEOUT).await?;
    let blocks = blocks_val["blocks"].as_array().cloned().unwrap_or_default();
    let terminals: Vec<&Value> =
        blocks.iter().filter(|b| b["creator_name"].as_str() == Some("com.superlogical.terminal")).collect();
    if terminals.is_empty() {
        bail!(
            "Rex session `{}` has no terminal blocks.",
            if session_label.is_empty() { &session_id } else { &session_label }
        );
    }

    let bq = block_query.map(str::trim).filter(|s| !s.is_empty());
    let chosen = if let Some(bq) = bq {
        named(&terminals, "block_id", bq)?
            .with_context(|| format!("Rex terminal block `{bq}` not found in session `{sq}`."))?
    } else {
        // Default to the active window's focused block from `session.view`, falling back to the first terminal.
        let focused_id =
            client.call("session.view", json!({ "session_id": session_id }), REX_RPC_TIMEOUT).await.ok().and_then(
                |view| {
                    let active_win = view["active_window_id"].as_str();
                    let windows = view["windows"].as_array()?;
                    let win = active_win
                        .and_then(|aid| windows.iter().find(|w| w["window_id"].as_str() == Some(aid)))
                        .or_else(|| windows.first())?;
                    win["focused_block_id"].as_str().map(str::to_owned)
                },
            );
        focused_id
            .as_deref()
            .and_then(|fid| terminals.iter().copied().find(|b| b["block_id"].as_str() == Some(fid)))
            .unwrap_or(terminals[0])
    };

    Ok(ResolvedBlock {
        session_id,
        session_label,
        block_id: chosen["block_id"].as_str().unwrap_or_default().to_owned(),
        block_label: chosen["label"].as_str().unwrap_or_default().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rex_name_picks_the_one_it_names_and_no_other() {
        let all = [
            json!({ "session_id": "session:12", "label": "build" }),
            json!({ "session_id": "session:1", "label": "notes" }),
            json!({ "session_id": "session:abc", "label": "session:12" }),
            json!({ "session_id": "session:abd", "label": "Notes" }),
        ];
        let all: Vec<&Value> = all.iter().collect();
        let id = |query: &str| {
            named(&all, "session_id", query).map(|one| one.map(|one| one["session_id"].as_str().unwrap().to_owned()))
        };
        assert_eq!(id("session:1").unwrap().as_deref(), Some("session:1"), "a whole id before the start of another");
        assert_eq!(id("session:12").unwrap().as_deref(), Some("session:12"), "an id before a label");
        assert_eq!(id("BUILD").unwrap().as_deref(), Some("session:12"));
        assert_eq!(id("session:abc").unwrap().as_deref(), Some("session:abc"));
        assert_eq!(id("nothing").unwrap(), None);
        for unclear in ["session:ab", "notes", ""] {
            let why = id(unclear).expect_err(unclear).to_string();
            assert!(why.contains("session:abd"), "{unclear:?}: {why}");
        }
    }

    #[test]
    fn parse_session_view_extracts_nested_splits_zoom_and_prunes_non_terminals() {
        let view = json!({
            "revision": 9,
            "session_id": "session:1",
            "active_window_id": "win:1",
            "windows": [
                {
                    "window_id": "win:1",
                    "label": "workspace",
                    "focused_block_id": "block:b",
                    "tiled_zoomed_block_id": "block:b",
                    "layers": [
                        {
                            "layer_id": "layer:1",
                            "kind": "tiled",
                            "bounds": [0, 0, 1, 1],
                            "layout": {
                                "rect": [0, 0, 1, 1],
                                "split": {
                                    "split_id": "split:root",
                                    "direction": "horizontal",
                                    "ratio": 0.4,
                                    "before": { "rect": [0, 0, 0.4, 1], "block_id": "block:a" },
                                    "after": {
                                        "rect": [0.4, 0, 0.6, 1],
                                        "split": {
                                            "split_id": "split:right",
                                            "direction": "vertical",
                                            "ratio": 0.5,
                                            "before": { "rect": [0.4, 0, 0.6, 0.5], "block_id": "block:b" },
                                            "after": { "rect": [0.4, 0.5, 0.6, 0.5], "block_id": "block:nonterm" }
                                        }
                                    }
                                }
                            },
                            "blocks": []
                        }
                    ]
                }
            ]
        });
        let terminals: HashSet<String> = ["block:a".to_owned(), "block:b".to_owned()].into_iter().collect();
        let (active, windows) = parse_session_view(&view, &terminals);
        assert_eq!(active.as_deref(), Some("win:1"));
        assert_eq!(windows.len(), 1);
        let win = &windows[0];
        assert_eq!(win.label, "workspace");
        assert_eq!(win.focused_block_id.as_deref(), Some("block:b"));
        assert_eq!(win.zoomed_block_id.as_deref(), Some("block:b"));
        assert_eq!(win.block_ids, vec!["block:a", "block:b"]);
        // Non-terminal block was pruned, collapsing the right-hand vertical split into block:b.
        assert_eq!(
            win.layout,
            Some(RexLayoutNode::Split {
                split_id: "split:root".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.4,
                before: Box::new(RexLayoutNode::Block { block_id: "block:a".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:b".into() }),
            })
        );
        assert!(win.floating_layers.is_empty());
    }

    #[test]
    fn parse_session_view_extracts_floating_layers_bounds_and_minimized_state() {
        let view = json!({
            "revision": 12,
            "session_id": "session:1",
            "active_window_id": "win:1",
            "windows": [
                {
                    "window_id": "win:1",
                    "label": "workspace",
                    "focused_block_id": "block:f1",
                    "layers": [
                        {
                            "layer_id": "layer:tiled",
                            "kind": "tiled",
                            "bounds": [0, 0, 1, 1],
                            "layout": { "rect": [0, 0, 1, 1], "block_id": "block:a" }
                        },
                        {
                            "layer_id": "layer:float1",
                            "kind": "floating",
                            "bounds": [0.15, 0.12, 0.7, 0.72],
                            "layout": { "rect": [0, 0, 1, 1], "block_id": "block:f1" }
                        },
                        {
                            "layer_id": "layer:float2",
                            "kind": "floating",
                            "state": "minimized",
                            "bounds": { "x": 0.2, "y": 0.2, "w": 0.5, "h": 0.5 },
                            "blocks": [{ "block_id": "block:f2" }]
                        }
                    ]
                }
            ]
        });
        let terminals: HashSet<String> =
            ["block:a".to_owned(), "block:f1".to_owned(), "block:f2".to_owned()].into_iter().collect();
        let (_, windows) = parse_session_view(&view, &terminals);
        assert_eq!(windows.len(), 1);
        let win = &windows[0];
        assert_eq!(win.focused_block_id.as_deref(), Some("block:f1"));
        assert_eq!(win.block_ids, vec!["block:a", "block:f1", "block:f2"]);
        assert_eq!(win.floating_layers.len(), 2);
        assert_eq!(win.floating_layers[0].layer_id, "layer:float1");
        assert_eq!(win.floating_layers[0].bounds, [0.15, 0.12, 0.7, 0.72]);
        assert!(!win.floating_layers[0].minimized);
        assert_eq!(win.floating_layers[0].block_ids, vec!["block:f1"]);
        assert_eq!(win.floating_layers[1].layer_id, "layer:float2");
        assert_eq!(win.floating_layers[1].bounds, [0.2, 0.2, 0.5, 0.5]);
        assert!(win.floating_layers[1].minimized);
        assert_eq!(win.floating_layers[1].block_ids, vec!["block:f2"]);
    }

    #[test]
    fn parse_terminal_process_extracts_homebrew_and_strips_login_dashes_and_flags() {
        let brew_val = json!({
            "foreground": {
                "pid": 9001,
                "name": "curl",
                "argv0": "/usr/bin/curl",
                "argv": ["curl", "-fsSL", "https://ghcr.io/v2/homebrew/core/rtk/blobs/sha256:abc"]
            },
            "ancestors": [
                {
                    "pid": 8900,
                    "name": "ruby",
                    "argv0": "/opt/homebrew/Library/Homebrew/vendor/portable-ruby/current/bin/ruby",
                    "argv": ["ruby", "-W1", "/opt/homebrew/Library/Homebrew/brew.rb", "upgrade"]
                },
                {
                    "pid": 8800,
                    "name": "bash",
                    "argv0": "/opt/homebrew/bin/brew",
                    "argv": ["/opt/homebrew/bin/brew", "upgrade"]
                },
                { "pid": 8700, "name": "zsh", "argv0": "-zsh" },
                { "pid": 1, "name": "launchd" }
            ]
        });
        let (proc_name, ancestors) = parse_terminal_process(&brew_val);
        assert_eq!(proc_name.as_deref(), Some("curl"));
        assert!(ancestors.contains(&"brew.rb".to_owned()), "expected brew.rb in {ancestors:?}");
        assert!(ancestors.contains(&"brew".to_owned()), "expected brew in {ancestors:?}");
        assert!(!ancestors.iter().any(|a| a.contains("launchd") || a.contains("http") || a.starts_with('-')));

        let shell_val = json!({
            "foreground": { "pid": 42, "argv0": "-zsh" },
            "ancestors": [{ "pid": 1, "name": "rex-server" }]
        });
        let (shell_proc, shell_anc) = parse_terminal_process(&shell_val);
        assert_eq!(shell_proc.as_deref(), Some("zsh"));
        assert!(shell_anc.is_empty());

        let claude_val = json!({
            "foreground": {
                "pid": 55,
                "name": "node",
                "argv": ["node", "--max-old-space-size=4096", "API_KEY=secret", "/opt/homebrew/bin/claude", "--model", "opus"]
            }
        });
        let (node_proc, node_anc) = parse_terminal_process(&claude_val);
        assert_eq!(node_proc.as_deref(), Some("node"));
        assert_eq!(node_anc, vec!["claude"]);
    }
}
