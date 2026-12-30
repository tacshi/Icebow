use super::*;

/// Maximum history entries returned by MCP `read_main(include_history: true)`.
const MAX_READ_MAIN_HISTORY_ENTRIES: usize = 24;

pub(super) fn diff_hash(diff: &str) -> String {
    if diff.is_empty() {
        return String::new();
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in diff.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn format_main_user_entry(text: &str, about: &[Quote], sidecar_handle: Option<&str>) -> String {
    let text = text.trim();
    if about.is_empty() {
        return text.to_owned();
    }
    let mut parts = Vec::new();
    for quote in about {
        let own_quote =
            sidecar_handle.is_some_and(|own| quote.quoted_sidecar().is_some_and(|(h, _)| h.eq_ignore_ascii_case(own)));
        if own_quote {
            if quote.reply.trim().is_empty() {
                parts.push("[Quoted your earlier reply]".to_owned());
            } else {
                parts.push(format!("[Quoted your earlier reply]\n{}", quote.reply.trim()));
            }
        } else {
            let trimmed_words = truncate_chars(quote.words.trim(), 1_500);
            let quoted = trimmed_words.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
            if quote.reply.trim().is_empty() {
                parts.push(quoted);
            } else {
                parts.push(format!("{quoted}\n\n{}", quote.reply.trim()));
            }
        }
    }
    if !text.is_empty() {
        parts.push(text.to_owned());
    }
    parts.join("\n\n")
}

pub(super) fn format_main_delta(
    conversation: &[crate::store::Timed],
    after_seq: u64,
    sidecar_handle: Option<&str>,
    parent_running: bool,
) -> (String, u64) {
    let latest_seq = conversation.last().map_or(after_seq, |t| t.seq.0.max(after_seq));
    let mut entries = Vec::new();
    for timed in conversation {
        if timed.seq.0 <= after_seq {
            continue;
        }
        match &timed.item {
            Item::Said { text, about, .. } => {
                let body = format_main_user_entry(text, about, sidecar_handle);
                if !body.is_empty() {
                    entries
                        .push(format!("User in main session:\n{}", truncate_chars(&body, MAX_MAIN_DELTA_ENTRY_CHARS)));
                }
            }
            Item::Message { text, .. } if !text.trim().is_empty() => {
                entries.push(format!(
                    "Main session replied:\n{}",
                    truncate_chars(text.trim(), MAX_MAIN_DELTA_ENTRY_CHARS)
                ));
            }
            Item::Proposal { text } if !text.trim().is_empty() => {
                entries.push(format!(
                    "Main session proposed:\n{}",
                    truncate_chars(text.trim(), MAX_MAIN_DELTA_ENTRY_CHARS)
                ));
            }
            Item::Note { text } if !text.trim().is_empty() => {
                entries
                    .push(format!("Main session noted:\n{}", truncate_chars(text.trim(), MAX_MAIN_DELTA_ENTRY_CHARS)));
            }
            _ => {}
        }
    }
    if entries.is_empty() {
        return (String::new(), latest_seq);
    }
    let total_count = entries.len();
    let mut kept = Vec::new();
    let mut size = 0usize;
    for entry in entries.into_iter().rev() {
        let added = entry.len() + 2;
        if size + added > MAX_MAIN_DELTA_CHARS && !kept.is_empty() {
            break;
        }
        size += added;
        kept.push(entry);
    }
    let omitted = kept.len() < total_count;
    kept.reverse();
    let mut body = Vec::new();
    if omitted {
        body.push(
            "[Earlier main-session messages omitted \u{2014} call `read_main(include_history: true)` for full history.]"
                .to_owned(),
        );
    }
    body.extend(kept);
    if parent_running {
        body.push(
            "[Note: the main session is currently still running; the above reflects its latest completed items so far.]"
                .to_owned(),
        );
    }
    (format!("Updates in main session since your last turn:\n\n{}", body.join("\n\n")), latest_seq)
}

pub(super) fn build_goal_summary(opening: &str, conversation: &[crate::store::Timed]) -> String {
    let mut parts = Vec::new();
    let opening = opening.trim();
    if !opening.is_empty() {
        parts.push(format!("Session goal:\n{}", truncate_chars(opening, 3_000)));
    }
    if let Some(latest_user) = conversation.iter().rev().find_map(|timed| match &timed.item {
        Item::Said { text, .. } if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    }) && latest_user != opening
    {
        parts.push(format!("Latest user request in main session:\n{}", truncate_chars(latest_user, 2_000)));
    }
    if let Some((heading, latest_reply)) = conversation.iter().rev().find_map(|timed| match &timed.item {
        Item::Message { text, .. } if !text.trim().is_empty() => Some(("Latest reply in main session:", text.trim())),
        Item::Proposal { text } if !text.trim().is_empty() => Some(("Latest proposal in main session:", text.trim())),
        _ => None,
    }) {
        parts.push(format!("{heading}\n{}", truncate_chars(latest_reply, MAX_MAIN_DELTA_ENTRY_CHARS)));
    }
    parts.join("\n\n")
}

pub(super) struct ParentHistory {
    pub(super) parent_turns: u64,
    pub(super) opening: Option<recap::Opening>,
    pub(super) conversation: Vec<crate::store::Timed>,
}

pub(super) fn pack_initial_context(
    home: &Path,
    requested_mode: SidecarContextMode,
    folders: &[PathBuf],
    session_befores: &std::collections::HashMap<PathBuf, String>,
    remote: bool,
    history: ParentHistory,
) -> (String, u64, String) {
    if requested_mode == SidecarContextMode::RepoOnly {
        let text = if folders.is_empty() {
            String::new()
        } else {
            let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
            format!("Workspace folders:\n{}", listed.join("\n"))
        };
        return (text, 0, String::new());
    }

    let ParentHistory { parent_turns, opening, conversation } = history;
    let seen_seq = conversation.last().map_or(0, |t| t.seq.0);
    let has_main_history = parent_turns > 0 || !conversation.is_empty();
    let opening_text = opening.as_ref().map_or("", |o| o.text.as_str());

    match resolve_context_mode_with_bases(requested_mode, folders, session_befores) {
        SidecarContextMode::Auto => (String::new(), seen_seq, String::new()),
        SidecarContextMode::RepoOnly => {
            let mut sections = Vec::new();
            if has_main_history {
                let goal = build_goal_summary(opening_text, &conversation);
                if !goal.is_empty() {
                    sections.push(goal);
                }
            }
            if !folders.is_empty() {
                let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                sections.push(format!("Workspace folders:\n{}", listed.join("\n")));
            }
            (sections.join("\n\n"), seen_seq, String::new())
        }
        SidecarContextMode::DiffAndGoal => {
            let mut sections = Vec::new();
            if has_main_history {
                let goal = build_goal_summary(opening_text, &conversation);
                if !goal.is_empty() {
                    sections.push(goal);
                }
            }
            let diff = build_diff_pack_with_bases(folders, session_befores, remote);
            let hash = diff_hash(&diff);
            if !diff.is_empty() {
                sections.push(diff);
            } else if !folders.is_empty() {
                let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                sections.push(format!("Workspace folders:\n{}", listed.join("\n")));
            }
            (sections.join("\n\n"), seen_seq, hash)
        }
        SidecarContextMode::RecentSummary => {
            let text = if has_main_history { recap::beside(home, opening, conversation) } else { String::new() };
            (text, seen_seq, String::new())
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pack_followup_delta(
    binding: &SidecarBinding,
    sidecar_handle: Option<&str>,
    requested_mode: Option<SidecarContextMode>,
    parent_running: bool,
    conversation: &[crate::store::Timed],
    folders: &[PathBuf],
    session_befores: &std::collections::HashMap<PathBuf, String>,
    remote: bool,
) -> SidecarSync {
    let next_context_mode =
        requested_mode.filter(|mode| *mode != SidecarContextMode::Auto && *mode != binding.context_mode);
    let effective_requested = next_context_mode.unwrap_or(binding.context_mode);

    let mut sections = Vec::new();
    let next_seen_seq = if effective_requested == SidecarContextMode::RepoOnly {
        binding.parent_seen_seq
    } else {
        let (delta, latest_seq) =
            format_main_delta(conversation, binding.parent_seen_seq, sidecar_handle, parent_running);
        if !delta.is_empty() {
            sections.push(delta);
        }
        latest_seq
    };

    let resolved = resolve_context_mode_with_bases(effective_requested, folders, session_befores);
    let check_diff = resolved == SidecarContextMode::DiffAndGoal
        || (effective_requested == SidecarContextMode::Auto && !binding.last_diff_hash.is_empty());
    let mut next_diff_hash = None;
    if check_diff {
        let diff = build_diff_pack_with_bases(folders, session_befores, remote);
        let hash = diff_hash(&diff);
        if !diff.is_empty() && hash != binding.last_diff_hash {
            sections.push(format!("Updated workspace state:\n{diff}"));
            next_diff_hash = Some(hash);
        }
    }

    SidecarSync {
        parent: binding.parent.clone(),
        role: binding.role.clone(),
        addon: sections.join("\n\n"),
        next_seen_seq,
        next_context_mode,
        next_diff_hash,
    }
}

pub(super) fn build_main_history_entries(
    opening: Option<&str>,
    turns: u64,
    conversation: &[crate::store::Timed],
    sidecar_handle: Option<&str>,
) -> Vec<Value> {
    let mut entries = Vec::new();
    if let Some(opening) = opening.map(str::trim).filter(|t| !t.is_empty())
        && (turns > 0 || !conversation.is_empty())
    {
        entries.push(json!({ "by": "user", "text": truncate_chars(opening, 4_000) }));
    }
    for timed in conversation {
        match &timed.item {
            Item::Said { text, about, .. } => {
                let body = format_main_user_entry(text, about, sidecar_handle);
                if !body.is_empty() {
                    entries.push(json!({
                        "seq": timed.seq.0,
                        "by": "user",
                        "text": truncate_chars(&body, 4_000),
                    }));
                }
            }
            Item::Message { text, .. } if !text.trim().is_empty() => {
                entries.push(json!({
                    "seq": timed.seq.0,
                    "by": "main",
                    "text": truncate_chars(text.trim(), 8_000),
                }));
            }
            Item::Proposal { text } if !text.trim().is_empty() => {
                entries.push(json!({
                    "seq": timed.seq.0,
                    "by": "main_proposal",
                    "text": truncate_chars(text.trim(), 8_000),
                }));
            }
            Item::Note { text } if !text.trim().is_empty() => {
                entries.push(json!({
                    "seq": timed.seq.0,
                    "by": "main_note",
                    "text": truncate_chars(text.trim(), 4_000),
                }));
            }
            _ => {}
        }
    }
    if entries.len() > MAX_READ_MAIN_HISTORY_ENTRIES {
        let keep_from = entries.len() - MAX_READ_MAIN_HISTORY_ENTRIES;
        entries = entries.split_off(keep_from);
    }
    entries
}

/// New files git does not track yet: `git diff HEAD` leaves them out, and they are often what most
/// needs inspection. Each text file that fits in `room` bytes is shown whole; the rest are named.
pub(super) fn untracked_pack(folder: &Path, mut room: usize) -> String {
    let Some(listed) = files::git_output(folder, &["ls-files", "--others", "--exclude-standard"]) else {
        return String::new();
    };
    let mut shown = String::new();
    let mut named = Vec::new();
    for path in listed.lines() {
        let text = std::fs::read(folder.join(path)).ok().filter(|bytes| !bytes.contains(&0));
        match text.and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(text) if text.len() <= room => {
                room -= text.len();
                shown.push_str(&format!("\nNew file (untracked) {path}:\n```\n{}\n```", text.trim_end()));
            }
            _ => named.push(path),
        }
    }
    if !named.is_empty() {
        shown.push_str(&format!("\nMore new files (untracked; inspect directly):\n{}", named.join("\n")));
    }
    shown
}
