//! Coalescing and file-path correlation helpers for incoming host update batches.

use std::collections::{HashMap, HashSet};

use icebow_client::{StepDelta, Update};
use icebow_proto::{SessionId, ShownFile};

/// Maximum size of a single coalesced terminal or Rex output chunk so incremental streaming bytes
/// never push a chunk or downstream buffer across protocol limits.
const MAX_COALESCED_OUTPUT_BYTES: usize = 256 * 1024;

fn percent_decode_path(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = raw.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            if byte == 0 {
                return None;
            }
            out.push(byte);
            changed = true;
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    if !changed {
        return None;
    }
    String::from_utf8(out).ok()
}

fn strip_fragment_and_query(raw: &str) -> &str {
    let trimmed = raw.trim();
    let before = trimmed.split_once('#').map_or(trimmed, |(path, _)| path);
    before.split_once('?').map_or(before, |(path, _)| path)
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_slashes(raw: &str) -> String {
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else {
        raw.strip_prefix(r"\\?\").unwrap_or(raw).to_owned()
    };
    let mut out = stripped.replace('\\', "/");
    while out.len() > 1 && out.ends_with('/') && !(out.len() == 3 && is_windows_drive_path(&out)) {
        out.pop();
    }
    out
}

fn decode_file_url(raw: &str) -> Option<String> {
    let address = raw.strip_prefix("file://")?;
    let slash = address.find('/')?;
    let (machine, path) = address.split_at(slash);
    if !machine.is_empty() && !machine.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let decoded = percent_decode_path(path).unwrap_or_else(|| path.to_owned());
    let normalized = if let Some(win) = decoded.strip_prefix('/').filter(|rest| is_windows_drive_path(rest)) {
        win.to_owned()
    } else {
        decoded
    };
    Some(normalize_slashes(&normalized))
}

fn normalized_paths_equal(a: &str, b: &str) -> bool {
    if is_windows_drive_path(a) || is_windows_drive_path(b) { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn segment_suffix_matches(full: &str, rel: &str) -> bool {
    if rel.is_empty() || full.len() < rel.len() {
        return false;
    }
    let start = full.len() - rel.len();
    let boundary = start == 0 || full.as_bytes()[start - 1] == b'/';
    if !boundary {
        return false;
    }
    let tail = &full[start..];
    if is_windows_drive_path(full) { tail.eq_ignore_ascii_case(rel) } else { tail == rel }
}

fn match_normalized_request(req_raw: &str, ret_norm: &str, host_home: Option<&str>) -> bool {
    if let Some(url_path) = decode_file_url(req_raw) {
        return normalized_paths_equal(&url_path, ret_norm);
    }
    let req_norm = normalize_slashes(req_raw);
    if req_norm.is_empty() {
        return false;
    }
    if let Some(rest) = req_norm.strip_prefix("~/") {
        if let Some(home) = host_home {
            let home_norm = normalize_slashes(home);
            if !home_norm.is_empty() {
                let joined = format!("{home_norm}/{rest}");
                return normalized_paths_equal(&joined, ret_norm);
            }
        }
        return segment_suffix_matches(ret_norm, rest);
    }
    if req_norm.starts_with('/') || is_windows_drive_path(&req_norm) {
        return normalized_paths_equal(&req_norm, ret_norm);
    }
    let rel = req_norm.trim_start_matches("./");
    segment_suffix_matches(ret_norm, rel)
}

/// Correlates an incoming `ShownFile` against the requested `Call::ReadFile` path, supporting
/// `file://` URLs, percent-encoding, `#L...` fragments, `~/` home paths, Windows `\\?\` / drive
/// paths, and relative session paths without allowing cross-directory false matches on absolute
/// or directory-qualified requests.
pub(in crate::host) fn read_file_path_matches(requested: &str, returned: &ShownFile, host_home: Option<&str>) -> bool {
    let clean = strip_fragment_and_query(requested);
    if clean.is_empty() {
        return false;
    }
    let ret_norm = normalize_slashes(&returned.path);
    if ret_norm.is_empty() {
        return false;
    }
    if match_normalized_request(clean, &ret_norm, host_home) {
        return true;
    }
    if !clean.starts_with("file://")
        && let Some(decoded) = percent_decode_path(clean)
        && match_normalized_request(&decoded, &ret_norm, host_home)
    {
        return true;
    }
    false
}

/// Returns whether `update` is a high-frequency streaming tick safe to coalesce over a 16ms frame
/// window without delaying interactive responses or connection transitions.
pub(crate) fn is_coalescable_streaming_update(update: &Update) -> bool {
    matches!(
        update,
        Update::Saying { .. }
            | Update::Busy { .. }
            | Update::SessionUpdated(_)
            | Update::StepDelta { .. }
            | Update::Output { fresh: false, .. }
            | Update::RexOutput { fresh: false, .. }
    )
}

/// Collapses superseded snapshot updates within a drained batch while preserving causal ordering
/// across connection, session-start, and per-session timeline/prose barriers (`Link`, `Started`,
/// `Saying`, `Busy`, `Steps`, `StepDelta`), preserving stable session insertion order, and keeping
/// `RexOutput` chunk boundaries intact so multi-chunk snapshots never merge with trailing live bytes.
pub(crate) fn coalesce_updates(mut updates: Vec<Update>) -> Vec<Update> {
    if updates.len() <= 1 {
        return updates;
    }

    // Pass 1 (forward): when multiple `Update::SessionUpdated` events for the same session arrive
    // within one barrier epoch (without an intervening `Link`/`Started`/`Sessions`/`SessionGone`
    // or per-session `Saying`/`Busy`/`Steps`/`StepDelta`), overwrite the earliest slot in-place so
    // insertion order across new sessions stays identical to uncoalesced delivery (`[A, B, A'] ->
    // [A', B]`, never `[B, A']`) without moving a `Done` state ahead of an intervening `Saying`.
    let mut keep = vec![true; updates.len()];
    let mut first_session_slot: HashMap<SessionId, usize> = HashMap::new();
    for idx in 0..updates.len() {
        match &updates[idx] {
            Update::Link(_) | Update::Started { .. } | Update::Sessions(_) => {
                first_session_slot.clear();
            }
            Update::SessionGone(id) => {
                first_session_slot.remove(id);
            }
            Update::Saying { session, .. }
            | Update::Busy { session, .. }
            | Update::Steps { session, .. }
            | Update::StepDelta { session, .. } => {
                first_session_slot.remove(session);
            }
            Update::SessionUpdated(summary) => {
                if let Some(&prev_idx) = first_session_slot.get(&summary.id) {
                    updates.swap(prev_idx, idx);
                    keep[idx] = false;
                } else {
                    first_session_slot.insert(summary.id.clone(), idx);
                }
            }
            _ => {}
        }
    }

    // Pass 2 (reverse): drop superseded snapshot/streaming updates before later authoritative
    // updates within each barrier epoch.
    let mut seen_sessions = false;
    let mut seen_projects = false;
    let mut seen_settings = false;
    let mut seen_activity = false;
    let mut seen_steps: HashSet<&SessionId> = HashSet::new();
    let mut seen_step_replaces: HashSet<(&SessionId, usize)> = HashSet::new();
    let mut seen_saying: HashSet<&SessionId> = HashSet::new();
    let mut seen_busy: HashSet<&SessionId> = HashSet::new();
    for (idx, update) in updates.iter().enumerate().rev() {
        if !keep[idx] {
            continue;
        }
        match update {
            Update::Link(_) | Update::Started { .. } => {
                seen_sessions = false;
                seen_projects = false;
                seen_settings = false;
                seen_activity = false;
                seen_steps.clear();
                seen_step_replaces.clear();
                seen_saying.clear();
                seen_busy.clear();
            }
            Update::Sessions(_) => {
                if seen_sessions {
                    keep[idx] = false;
                } else {
                    seen_sessions = true;
                }
            }
            Update::SessionUpdated(_) | Update::SessionGone(_) => {
                if seen_sessions {
                    keep[idx] = false;
                }
            }
            Update::Projects(_) => {
                if seen_projects {
                    keep[idx] = false;
                } else {
                    seen_projects = true;
                }
            }
            Update::Settings(_) => {
                if seen_settings {
                    keep[idx] = false;
                } else {
                    seen_settings = true;
                }
            }
            Update::Activity(_) => {
                if seen_activity {
                    keep[idx] = false;
                } else {
                    seen_activity = true;
                }
            }
            Update::Steps { session, .. } => {
                seen_step_replaces.retain(|(s, _)| *s != session);
                if !seen_steps.insert(session) {
                    keep[idx] = false;
                }
            }
            Update::StepDelta { session, delta } => {
                if seen_steps.contains(session) {
                    keep[idx] = false;
                } else {
                    match delta {
                        StepDelta::Replace { index, .. } => {
                            if !seen_step_replaces.insert((session, *index)) {
                                keep[idx] = false;
                            }
                        }
                        StepDelta::Push(_) | StepDelta::Rewind { .. } => {
                            seen_step_replaces.retain(|(s, _)| *s != session);
                        }
                    }
                }
            }
            Update::Saying { session, .. } => {
                // `Steps` / `StepDelta` can clear the live `saying` buffer, so step updates before
                // `Saying` must not be collapsed into step updates after `Saying`.
                seen_steps.remove(session);
                seen_step_replaces.retain(|(s, _)| *s != session);
                if !seen_saying.insert(session) {
                    keep[idx] = false;
                }
            }
            Update::Busy { session, .. } if !seen_busy.insert(session) => keep[idx] = false,
            _ => {}
        }
    }
    let mut out: Vec<Update> = Vec::with_capacity(updates.len());
    for (update, keep_item) in updates.into_iter().zip(keep) {
        if !keep_item {
            continue;
        }
        // Only merge local/remote terminal `Update::Output` streaming chunks (bounded by
        // `MAX_COALESCED_OUTPUT_BYTES`). `Update::RexOutput` chunks are delivered intact so
        // multi-chunk snapshots (`fresh: true` followed by `fresh: false` continuations) can never
        // have trailing live output merged across their 4 MiB snapshot cap before `RexFeed::push`.
        match (out.last_mut(), update) {
            (
                Some(Update::Output { terminal: prev_t, data: prev_data, fresh: false }),
                Update::Output { terminal, data, fresh: false },
            ) if *prev_t == terminal && prev_data.len().saturating_add(data.len()) <= MAX_COALESCED_OUTPUT_BYTES => {
                prev_data.extend_from_slice(&data);
            }
            (_, next) => out.push(next),
        }
    }
    out
}
