//! Pure query, grouping, sorting, filtering, and handoff-prompt helpers for Rex snapshots.

use crate::i18n::{tr_args_string, tr_string};
use icebow_proto::{ProjectId, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, clean_rex_pwd};

use super::{
    RexPaneRow, RexServerGroup, RexSessionRow, RexTabRow, RexTarget, is_terminal_block, layout,
    rex_detail_display_label, session_windows,
};
use crate::{
    host::Host,
    ui::{GitHubTone, Icon},
};

const HANDOFF_TAIL_LINES: usize = 80;

/// Case-insensitive multi-token search matcher shared by the sidebar search and palette.
#[cfg(test)]
pub(super) fn matches_query(row: &RexPaneRow, query: &str) -> bool {
    let tokens: Vec<String> = query.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
    if tokens.is_empty() {
        return true;
    }
    let haystack = [
        "rex",
        row.target.host_label.as_str(),
        row.target.host_id.as_str(),
        row.target.session_label.as_str(),
        row.target.session_id.as_str(),
        row.target.block_label.as_str(),
        row.target.block_id.as_str(),
        row.title.as_deref().unwrap_or(""),
        row.pwd.as_deref().unwrap_or(""),
        row.program_state.as_deref().unwrap_or(""),
        row.program_kind.as_deref().unwrap_or(""),
        row.program_detail.as_deref().unwrap_or(""),
    ]
    .join(" ")
    .to_ascii_lowercase();
    tokens.iter().all(|tok| haystack.contains(tok.as_str()))
}

/// Case-insensitive multi-token search matcher for session-grouped sidebar rows: matches host,
/// session name, or any pane's title/label/pwd/OSC 7501 status detail.
pub(in crate::screens) fn matches_session_query(row: &RexSessionRow, query: &str) -> bool {
    let tokens: Vec<String> = query.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
    if tokens.is_empty() {
        return true;
    }
    let mut parts: Vec<&str> =
        vec!["rex", row.host_label.as_str(), row.host_id.as_str(), row.session_label.as_str(), row.session_id.as_str()];
    for pane in &row.panes {
        parts.push(pane.target.block_label.as_str());
        parts.push(pane.target.block_id.as_str());
        if let Some(t) = pane.title.as_deref() {
            parts.push(t);
        }
        if let Some(p) = pane.pwd.as_deref() {
            parts.push(p);
        }
        if let Some(s) = pane.program_state.as_deref() {
            parts.push(s);
        }
        if let Some(k) = pane.program_kind.as_deref() {
            parts.push(k);
        }
        if let Some(d) = pane.program_detail.as_deref() {
            parts.push(d);
        }
    }
    let haystack = parts.join(" ").to_ascii_lowercase();
    tokens.iter().all(|tok| haystack.contains(tok.as_str()))
}

pub(in crate::screens) fn is_blocked_state(state: Option<&str>) -> bool {
    state.is_some_and(|s| s.eq_ignore_ascii_case("blocked"))
}

pub(super) fn state_sort_rank(state: Option<&str>) -> u8 {
    match state.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("blocked") => 0,
        Some("error") => 1,
        Some("working") => 2,
        Some("done") => 3,
        _ => 4,
    }
}

pub(in crate::screens) fn status_badge(
    state: &Option<String>,
    kind: &Option<String>,
) -> (Icon, Option<GitHubTone>, String) {
    let normalized = state.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let clean_kind = kind.as_deref().map(str::trim).filter(|k| !k.is_empty()).map(title_case_token);
    match normalized.as_deref() {
        Some("blocked") => {
            let text = match clean_kind {
                Some(k) => tr_args_string("app.rex_query.blocked_k", &[("k", &k)]),
                None => tr_string("app.sessions_glance.blocked"),
            };
            (Icon::Eye, Some(GitHubTone::Warning), text)
        }
        Some("error") => (Icon::Conflict, Some(GitHubTone::Danger), tr_string("common.error")),
        Some("working") => (Icon::Arc, Some(GitHubTone::Accent), tr_string("app.glance_tile.working")),
        Some("done") => (Icon::Check, Some(GitHubTone::Success), tr_string("common.done")),
        Some("idle") | None => (Icon::Terminal, None, tr_string("app.panels_rex.idle")),
        Some(other) => (Icon::Terminal, None, title_case_token(other)),
    }
}

pub(super) fn title_case_token(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub(in crate::screens) fn flatten_panes(list: &RexListSnapshot) -> Vec<RexPaneRow> {
    flatten_panes_with(list, |h| h.label.clone())
}

pub(super) fn flatten_panes_for_host(host: Host, list: &RexListSnapshot, untracked_read: bool) -> Vec<RexPaneRow> {
    flatten_panes_with(list, |h| rex_detail_display_label(host, h, untracked_read))
}

fn flatten_panes_with(list: &RexListSnapshot, label_of: impl Fn(&RexHostDetail) -> String) -> Vec<RexPaneRow> {
    let mut rows = Vec::new();
    for host in &list.hosts {
        if host.state != RexHostState::Connected {
            continue;
        }
        let host_label = label_of(host);
        for sess in &host.sessions {
            for blk in &sess.blocks {
                if !is_terminal_block(blk) {
                    continue;
                }
                rows.push(RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: host_label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                    process: blk.process.clone(),
                    process_ancestors: blk.process_ancestors.clone(),
                });
            }
        }
    }
    rows.sort_by(|a, b| {
        state_sort_rank(a.program_state.as_deref())
            .cmp(&state_sort_rank(b.program_state.as_deref()))
            .then_with(|| a.target.host_label.to_lowercase().cmp(&b.target.host_label.to_lowercase()))
            .then_with(|| a.target.display_name().to_lowercase().cmp(&b.target.display_name().to_lowercase()))
    });
    rows
}

/// Groups all terminal panes of connected Rex hosts by session (preserving pane order within each
/// session for stable pane tabs) and sorts sessions by highest severity state, host, and name.
pub(in crate::screens) fn group_sessions(list: &RexListSnapshot) -> Vec<RexSessionRow> {
    let mut sessions = Vec::new();
    for host in &list.hosts {
        if host.state != RexHostState::Connected {
            continue;
        }
        for sess in &host.sessions {
            let panes: Vec<RexPaneRow> = sess
                .blocks
                .iter()
                .filter(|blk| is_terminal_block(blk))
                .map(|blk| RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: host.label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                    process: blk.process.clone(),
                    process_ancestors: blk.process_ancestors.clone(),
                })
                .collect();
            if panes.is_empty() {
                continue;
            }
            let tabs = layout::windows_for_session(host, sess).into_iter().map(RexTabRow::from_window).collect();
            sessions.push(RexSessionRow {
                host_id: host.id.clone(),
                host_label: host.label.clone(),
                host_icon: host.icon.clone(),
                session_id: sess.session_id.clone(),
                session_label: sess.label.clone(),
                panes,
                tabs,
            });
        }
    }
    sessions.sort_by(|a, b| {
        let rank_a = a.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(4);
        let rank_b = b.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(4);
        rank_a
            .cmp(&rank_b)
            .then_with(|| a.host_display().to_lowercase().cmp(&b.host_display().to_lowercase()))
            .then_with(|| a.session_display().to_lowercase().cmp(&b.session_display().to_lowercase()))
    });
    sessions
}

#[cfg(test)]
pub(super) fn server_group_from_detail(host: &RexHostDetail) -> RexServerGroup {
    server_group_from_detail_with(host, &host.label, host.icon.clone(), host.is_local)
}

pub(super) fn server_group_from_detail_with(
    host: &RexHostDetail,
    host_label: &str,
    host_icon: Option<String>,
    is_local: bool,
) -> RexServerGroup {
    let mut sessions = Vec::new();
    for sess in &host.sessions {
        let panes: Vec<RexPaneRow> = sess
            .blocks
            .iter()
            .filter(|blk| is_terminal_block(blk))
            .map(|blk| RexPaneRow {
                target: RexTarget {
                    host_id: host.id.clone(),
                    host_label: host_label.to_owned(),
                    session_id: sess.session_id.clone(),
                    session_label: sess.label.clone(),
                    block_id: blk.block_id.clone(),
                    block_label: blk.label.clone(),
                },
                title: blk.title.clone(),
                pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                program_state: blk.program_state.clone(),
                program_kind: blk.program_kind.clone(),
                program_detail: blk.program_detail.clone(),
                process: blk.process.clone(),
                process_ancestors: blk.process_ancestors.clone(),
            })
            .collect();
        let tabs = layout::windows_for_session_labeled(host, host_label, sess)
            .into_iter()
            .map(RexTabRow::from_window)
            .collect();
        sessions.push(RexSessionRow {
            host_id: host.id.clone(),
            host_label: host_label.to_owned(),
            host_icon: host_icon.clone(),
            session_id: sess.session_id.clone(),
            session_label: sess.label.clone(),
            panes,
            tabs,
        });
    }
    sessions.sort_by(|a, b| {
        let rank_a = a.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(5);
        let rank_b = b.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(5);
        rank_a.cmp(&rank_b).then_with(|| a.session_display().to_lowercase().cmp(&b.session_display().to_lowercase()))
    });
    RexServerGroup {
        host_id: host.id.clone(),
        host_label: host_label.to_owned(),
        host_icon,
        is_local,
        connected: true,
        sessions,
    }
}

fn server_group_rank(group: &RexServerGroup) -> u8 {
    group
        .sessions
        .iter()
        .flat_map(|s| s.panes.iter())
        .map(|p| state_sort_rank(p.program_state.as_deref()))
        .min()
        .unwrap_or(5)
}

pub(super) fn sort_server_groups(groups: &mut [(Host, RexServerGroup)]) {
    groups.sort_by(|(host_a, a), (host_b, b)| {
        let a_this_computer = !host_a.elsewhere() && a.is_local;
        let b_this_computer = !host_b.elsewhere() && b.is_local;
        server_group_rank(a)
            .cmp(&server_group_rank(b))
            .then_with(|| b_this_computer.cmp(&a_this_computer))
            .then_with(|| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()))
    });
}

/// Groups connected Rex servers together with their terminal sessions (including empty `"No tabs"`
/// sessions so users can see them and add tabs directly with `+`) for the `Rex` sidebar tab,
/// preserving connected servers even when they have 0 sessions yet.
#[cfg(test)]
pub(in crate::screens) fn group_by_server(list: &RexListSnapshot) -> Vec<RexServerGroup> {
    let mut groups: Vec<RexServerGroup> =
        list.hosts.iter().filter(|host| host.state == RexHostState::Connected).map(server_group_from_detail).collect();
    groups.sort_by(|a, b| {
        server_group_rank(a)
            .cmp(&server_group_rank(b))
            .then_with(|| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()))
    });
    groups
}

/// Returns all terminal panes belonging to one Rex session in server order (for pane tabs).
pub(super) fn session_panes(
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
) -> Vec<RexPaneRow> {
    session_panes_with(list, host_id, host_label, session_id, |h| h.label.clone())
}

pub(super) fn session_panes_for_host(
    icebow_host: Host,
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
) -> Vec<RexPaneRow> {
    session_panes_with(list, host_id, host_label, session_id, |h| rex_detail_display_label(icebow_host, h, false))
}

fn session_panes_with(
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
    label_of: impl Fn(&RexHostDetail) -> String,
) -> Vec<RexPaneRow> {
    for host in &list.hosts {
        if host.id != host_id && !host.label.eq_ignore_ascii_case(host_label) {
            continue;
        }
        let resolved_label = label_of(host);
        if let Some(sess) = host.sessions.iter().find(|s| s.session_id == session_id) {
            return sess
                .blocks
                .iter()
                .filter(|blk| is_terminal_block(blk))
                .map(|blk| RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: resolved_label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                    process: blk.process.clone(),
                    process_ancestors: blk.process_ancestors.clone(),
                })
                .collect();
        }
    }
    Vec::new()
}

/// Returns the ordered block IDs to keep live-watched for `target`:
/// - Desktop: all panes in the active window.
/// - Touch tablet (`!desktop && tablet_panes`): all panes in the active window plus the immediate
///   previous and next windows so swiping horizontally reveals live, already-rendered panes.
/// - Touch phone (`!desktop && !tablet_panes`): the active pane plus its immediate previous and
///   next sibling panes in the session.
pub(super) fn watched_blocks_for_list(
    list: &RexListSnapshot,
    target: &RexTarget,
    desktop: bool,
    tablet_panes: bool,
) -> Vec<String> {
    let mut out = vec![target.block_id.clone()];
    let mut push_unique = |id: &str| {
        if !id.is_empty() && !out.iter().any(|existing| existing == id) {
            out.push(id.to_owned());
        }
    };
    if !desktop && !tablet_panes {
        let panes = session_panes(list, &target.host_id, &target.host_label, &target.session_id);
        if let Some(idx) = panes.iter().position(|p| p.target.block_id == target.block_id) {
            if idx > 0 {
                push_unique(&panes[idx - 1].target.block_id);
            }
            if idx + 1 < panes.len() {
                push_unique(&panes[idx + 1].target.block_id);
            }
        }
        return out;
    }

    let windows = session_windows(list, &target.host_id, &target.host_label, &target.session_id);
    if let Some(active_idx) = windows.iter().position(|w| w.contains_block(&target.block_id)) {
        for pane in &windows[active_idx].panes {
            push_unique(&pane.target.block_id);
        }
        if !desktop {
            if active_idx > 0 {
                for pane in &windows[active_idx - 1].panes {
                    push_unique(&pane.target.block_id);
                }
            }
            if active_idx + 1 < windows.len() {
                for pane in &windows[active_idx + 1].panes {
                    push_unique(&pane.target.block_id);
                }
            }
        }
    }
    out
}

pub(super) fn choose_initial_target(
    rows: &[RexPaneRow],
    jump_to_blocked: bool,
    side_by_side: bool,
) -> Option<RexTarget> {
    if let Some(blocked) = rows.iter().find(|r| r.is_blocked())
        && (jump_to_blocked || side_by_side)
    {
        return Some(blocked.target.clone());
    }
    if side_by_side { rows.first().map(|r| r.target.clone()) } else { None }
}

pub(in crate::screens) fn pane_title(row: &RexPaneRow) -> String {
    let base = row.target.display_name();
    if !base.is_empty() {
        return base;
    }
    row.title.clone().unwrap_or_else(|| row.target.block_id.clone())
}

pub(in crate::screens) fn pane_subtitle(row: &RexPaneRow, multi_host: bool) -> String {
    let mut parts = Vec::new();
    if multi_host && !row.target.host_label.is_empty() {
        parts.push(row.target.host_label.clone());
    }
    if let Some(detail) = row.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(detail.to_owned());
    } else if let Some(pwd) = row.pwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(pwd.to_owned());
    } else if let Some(title) = row.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(title.to_owned());
    }
    parts.join(" \u{00b7} ")
}

/// Builds the initial Icebow session prompt when handing off a Rex terminal pane via
/// **Continue in Icebow**, carrying all pane metadata, OSC 7501 status, and recent output.
pub(super) fn build_handoff_prompt(target: &RexTarget, snapshot: Option<&RexPaneSnapshot>) -> String {
    let host_name = if target.host_label.is_empty() { &target.host_id } else { &target.host_label };
    let mut out = format!("Continue work from Rex pane `{}` on {host_name}.\n\n", target.display_name());
    out.push_str(&format!("- Host: `{host_name}` (`{}`)\n", target.host_id));
    if target.session_label.is_empty() || target.session_label == target.session_id {
        out.push_str(&format!("- Session: `{}`\n", target.session_id));
    } else {
        out.push_str(&format!("- Session: `{}` (`{}`)\n", target.session_label, target.session_id));
    }
    if target.block_label.is_empty() || target.block_label == target.block_id {
        out.push_str(&format!("- Block: `{}`\n", target.block_id));
    } else {
        out.push_str(&format!("- Block: `{}` (`{}`)\n", target.block_label, target.block_id));
    }
    if let Some(snap) = snapshot {
        if let Some(pwd) = snap.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()) {
            out.push_str(&format!("- Working directory: `{pwd}`\n"));
        }
        if let Some(state) = snap.program_state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let mut status_line = state.to_owned();
            if let Some(kind) = snap.program_kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                status_line.push_str(&format!(" ({kind})"));
            }
            if let Some(detail) = snap.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                status_line.push_str(&format!(": {detail}"));
            }
            out.push_str(&format!("- OSC 7501 status: {status_line}\n"));
        }
        let trimmed = snap.output.trim_end();
        if !trimmed.is_empty() {
            let lines: Vec<&str> = trimmed.lines().collect();
            let tail = if lines.len() <= HANDOFF_TAIL_LINES {
                trimmed.to_owned()
            } else {
                lines[lines.len() - HANDOFF_TAIL_LINES..].join("\n")
            };
            out.push_str("\nRecent terminal output:\n```\n");
            out.push_str(&tail);
            out.push_str("\n```\n");
        }
    }
    let tool_host = if target.host_id.is_empty() { host_name } else { &target.host_id };
    out.push_str(&format!(
        "\n(You can inspect or reply back to that Rex pane with `read_rex` or `message_rex` using host=\"{tool_host}\", session=\"{}\", block=\"{}\".)",
        target.session_id, target.block_id
    ));
    out
}

/// Finds the most specific registered Icebow project whose path matches or contains a Rex pane's `pwd`.
pub(super) fn match_project_for_pwd(projects: &[(ProjectId, String, String)], pwd: Option<&str>) -> Option<ProjectId> {
    let cleaned = clean_rex_pwd(pwd?);
    let raw_pwd = cleaned.trim().trim_end_matches('/');
    if raw_pwd.is_empty() {
        return None;
    }
    let mut best: Option<(usize, ProjectId)> = None;
    for (id, abs, written) in projects {
        for candidate in [abs.trim_end_matches('/'), written.trim_end_matches('/')] {
            if candidate.is_empty() {
                continue;
            }
            let matches = raw_pwd == candidate
                || (raw_pwd.len() > candidate.len()
                    && raw_pwd.starts_with(candidate)
                    && raw_pwd.as_bytes()[candidate.len()] == b'/');
            if matches && best.as_ref().is_none_or(|(len, _)| candidate.len() > *len) {
                best = Some((candidate.len(), id.clone()));
            }
        }
    }
    best.map(|(_, id)| id)
}

pub(super) fn sibling_after_close(panes: &[RexPaneRow], block: &str) -> Option<RexTarget> {
    // The live list may already have removed the exited block.
    let next = match panes.iter().position(|p| p.target.block_id == block) {
        Some(0) => panes.get(1),
        Some(i) => panes.get(i - 1),
        None => panes.first(),
    };
    next.map(|p| p.target.clone())
}
