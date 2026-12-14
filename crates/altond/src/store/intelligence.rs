//! Observed project intelligence derived directly from Alton's recorded session history:
//! active sibling sessions and claims, recent completed/accepted outcomes, open/failing PRs,
//! recently observed passing verification commands, and other open goals in the same project.

use std::collections::{HashMap, HashSet};

use alton_proto::{
    Changes, Ci, CiState, GitHubKind, GitHubLink, Goal, Handed, Item, SessionId, SessionState, StepKind, StepStatus,
    checks,
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;

use super::{Store, as_it_stands, ci_from, now_ms, row, state_named};

const MAX_PROJECTS: usize = 3;
const MAX_ACTIVE_SIBLINGS: usize = 5;
const MAX_RECENT_OUTCOMES: usize = 4;
const MAX_RECENT_SCAN: usize = 12;
const MAX_CHECK_SCAN_SESSIONS: usize = 15;
const MAX_VERIFIED_CHECKS: usize = 4;
const MAX_OTHER_GOALS: usize = 3;
const MAX_CHECK_CMD_CHARS: usize = 120;
const MAX_BRIEF_CHARS: usize = 2_400;
const RECENT_WINDOW_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// Canonical project identity resolved for a session (mapping worktrees back to their origin root).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ProjectMeta {
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

/// An observed verification command (test/build/lint/format) recorded during a session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ObservedCheck {
    pub kind: &'static str,
    pub command: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_passed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_failed: Option<u64>,
}

struct SiblingRow {
    id: i64,
    session_id: SessionId,
    title: String,
    state: SessionState,
    retrying: bool,
    says: String,
    branch: Option<String>,
    changes: Option<Changes>,
    handed: Option<Handed>,
    ci: Option<Ci>,
}

fn clean_line(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    let mut count = 0usize;
    for ch in raw.chars() {
        let mapped = match ch {
            '\n' | '\r' | '\t' => ' ',
            '<' | '>' => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        if mapped.is_whitespace() {
            if !out.is_empty() && !prev_space {
                if count + 1 >= max_chars {
                    break;
                }
                out.push(' ');
                count += 1;
                prev_space = true;
            }
        } else {
            if count + 1 >= max_chars {
                out.push('\u{2026}');
                break;
            }
            out.push(mapped);
            count += 1;
            prev_space = false;
        }
    }
    out.trim().to_owned()
}

fn load_effective_items(db: &Connection, session_id: i64) -> Result<Vec<super::Timed>> {
    let mut stmt = db.prepare("SELECT seq, at_ms, body FROM items WHERE session_id = ?1 ORDER BY seq")?;
    let rows = stmt
        .query_map([session_id], |r| {
            let seq = alton_proto::Seq(r.get::<_, i64>(0)? as u64);
            let at = r.get::<_, i64>(1)? as u64;
            let body: String = r.get(2)?;
            Ok((seq, at, body))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let timed: Vec<super::Timed> = rows
        .into_iter()
        .filter_map(|(seq, at, body)| {
            let item = serde_json::from_str::<Item>(&body).ok()?;
            Some(super::Timed { seq, at, item })
        })
        .collect();
    Ok(as_it_stands(timed))
}

fn is_latest_answer_accepted(items: &[super::Timed]) -> bool {
    let Some(answer_pos) = items.iter().rposition(|t| matches!(t.item, Item::Message { .. })) else {
        return false;
    };
    let answer_seq = items[answer_pos].seq.0;
    items[answer_pos + 1..]
        .iter()
        .rev()
        .find_map(|t| match t.item {
            Item::CompletionReview { answer, accepted, .. } if answer == answer_seq => Some(accepted),
            _ => None,
        })
        .unwrap_or(false)
}

fn session_claims(db: &Connection, session_id: i64) -> Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT what FROM claims WHERE session_id = ?1 ORDER BY since_ms LIMIT 3")?;
    let rows = stmt.query_map([session_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().map(|w| clean_line(&w, 40)).filter(|w| !w.is_empty()).collect())
}

fn session_pr_links(db: &Connection, session_id: i64) -> Result<Vec<GitHubLink>> {
    let mut stmt = db.prepare(
        "SELECT kind, number, title, url, state, repo, head_sha, draft
         FROM session_github_links WHERE session_id = ?1 AND kind = 'pull_request'
         ORDER BY linked_ms DESC LIMIT 2",
    )?;
    let rows = stmt
        .query_map([session_id], |r| {
            Ok(GitHubLink {
                kind: GitHubKind::PullRequest,
                number: r.get::<_, i64>(1)? as u64,
                title: r.get(2)?,
                url: r.get(3)?,
                state: r.get(4)?,
                repo: r.get(5)?,
                head_sha: r.get(6)?,
                draft: r.get::<_, i64>(7)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn load_siblings(
    db: &Connection,
    project_root: &str,
    exclude_session_id: i64,
    states: &[&str],
    min_updated_ms: i64,
    limit: usize,
) -> Result<Vec<SiblingRow>> {
    let placeholders = (0..states.len()).map(|i| format!("?{}", i + 5)).collect::<Vec<_>>().join(", ");
    let sql = format!(
        "SELECT DISTINCT s.id, s.title, s.state, s.says, s.changes, s.handed, s.ci, s.recovery,
                (SELECT sp2.branch FROM session_projects sp2
                 WHERE sp2.session_id = s.id AND COALESCE(sp2.origin, sp2.path) = ?1
                 ORDER BY sp2.position LIMIT 1)
         FROM sessions s
         JOIN session_projects sp ON sp.session_id = s.id
         WHERE COALESCE(sp.origin, sp.path) = ?1
           AND s.id != ?2
           AND s.archived = 0
           AND s.role_meta IS NULL
           AND s.updated_ms >= ?3
           AND s.state IN ({placeholders})
         ORDER BY s.updated_ms DESC, s.id DESC
         LIMIT ?4"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut bind: Vec<rusqlite::types::Value> = vec![
        rusqlite::types::Value::Text(project_root.to_owned()),
        rusqlite::types::Value::Integer(exclude_session_id),
        rusqlite::types::Value::Integer(min_updated_ms),
        rusqlite::types::Value::Integer(limit as i64),
    ];
    for st in states {
        bind.push(rusqlite::types::Value::Text((*st).to_owned()));
    }
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind), |r| {
            let id: i64 = r.get(0)?;
            let state_raw: String = r.get(2)?;
            let recovery: Option<String> = r.get(7)?;
            let retrying = recovery
                .and_then(|raw| serde_json::from_str::<alton_proto::Recovery>(&raw).ok())
                .is_some_and(|rec| !rec.given_up && rec.waits());
            Ok(SiblingRow {
                id,
                session_id: SessionId(format!("w{id}")),
                title: r.get(1)?,
                state: state_named(&state_raw),
                retrying,
                says: r.get(3)?,
                changes: r.get::<_, Option<String>>(4)?.and_then(|s| serde_json::from_str(&s).ok()),
                handed: r.get::<_, Option<String>>(5)?.and_then(|s| serde_json::from_str(&s).ok()),
                ci: ci_from(r.get(6)?),
                branch: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn collect_verified_checks(db: &Connection, project_root: &str, exclude_session_id: i64) -> Result<Vec<String>> {
    let mut stmt = db.prepare(
        "SELECT DISTINCT s.id
         FROM sessions s
         JOIN session_projects sp ON sp.session_id = s.id
         WHERE COALESCE(sp.origin, sp.path) = ?1
           AND s.id != ?2
           AND s.archived = 0
           AND s.role_meta IS NULL
         ORDER BY s.updated_ms DESC, s.id DESC
         LIMIT ?3",
    )?;
    let session_ids = stmt
        .query_map(params![project_root, exclude_session_id, MAX_CHECK_SCAN_SESSIONS as i64], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Track (distinct_session_count, latest_at_ms) per normalized check command, considering ONLY
    // the latest run of each command within a session so later-broken checks are never advertised.
    let mut stats: HashMap<String, (usize, u64)> = HashMap::new();
    for sid in session_ids {
        let items = load_effective_items(db, sid)?;
        let mut latest_by_target: HashSet<(Option<String>, Option<String>, String)> = HashSet::new();
        let mut command_state: HashMap<String, (bool, u64)> = HashMap::new();
        for timed in items.into_iter().rev() {
            let Item::Step { detail: Some(detail), .. } = timed.item else { continue };
            if detail.kind != Some(StepKind::Command) || detail.status == StepStatus::Running {
                continue;
            }
            let Some(raw_cmd) = detail.command.as_deref() else { continue };
            let Some(norm) = checks::normalize_check_command(raw_cmd) else { continue };
            if norm.chars().count() > MAX_CHECK_CMD_CHARS {
                continue;
            }
            if !latest_by_target.insert((detail.computer, detail.cwd, norm.clone())) {
                continue;
            }
            let passed = detail.status == StepStatus::Done && detail.exit_code == Some(0);
            let entry = command_state.entry(norm).or_insert((true, 0));
            if !passed {
                entry.0 = false;
            } else {
                entry.1 = entry.1.max(timed.at);
            }
        }
        for (cmd, (all_passed, at)) in command_state {
            if all_passed {
                let entry = stats.entry(cmd).or_insert((0, 0));
                entry.0 += 1;
                entry.1 = entry.1.max(at);
            }
        }
    }
    let mut ranked: Vec<(String, usize, u64)> = stats.into_iter().map(|(cmd, (count, at))| (cmd, count, at)).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0)));
    Ok(ranked.into_iter().take(MAX_VERIFIED_CHECKS).map(|(cmd, _, _)| cmd).collect())
}

fn other_open_goals(db: &Connection, project_root: &str, session: &SessionId) -> Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT data FROM goals WHERE project_path = ?1 ORDER BY id DESC")?;
    let rows = stmt.query_map([project_root], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for data in rows {
        let Ok(goal) = serde_json::from_str::<Goal>(&data) else { continue };
        if goal.completed || goal.sessions.contains(session) {
            continue;
        }
        let title = clean_line(&goal.title, 70);
        if !title.is_empty() {
            out.push(title);
            if out.len() >= MAX_OTHER_GOALS {
                break;
            }
        }
    }
    Ok(out)
}

fn format_pr_and_ci(ci: Option<&Ci>, links: &[GitHubLink]) -> Option<String> {
    if let Some(ci) = ci {
        let pr_prefix = ci.pr.as_ref().map(|p| format!("PR #{} ", p.number)).unwrap_or_default();
        match ci.state {
            CiState::Failed => {
                let failed = if ci.failed.is_empty() {
                    String::new()
                } else {
                    format!(": {}", clean_line(&ci.failed.join(", "), 50))
                };
                return Some(format!("{pr_prefix}CI failed{failed}"));
            }
            CiState::Passed => return Some(format!("{pr_prefix}CI passed")),
            CiState::Merged => return Some(format!("{pr_prefix}merged")),
            CiState::Running => return Some(format!("{pr_prefix}CI running")),
            CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => {}
        }
    }
    let link = links.first()?;
    let state = clean_line(&link.state, 16);
    if state.is_empty() { Some(format!("PR #{}", link.number)) } else { Some(format!("PR #{} {state}", link.number)) }
}

fn format_project_section(
    db: &Connection,
    meta: &ProjectMeta,
    session: &SessionId,
    session_id: i64,
    include_header: bool,
    cutoff_ms: i64,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let active_candidates =
        load_siblings(db, &meta.path, session_id, &["running", "waiting", "stopped"], 0, MAX_RECENT_SCAN)?;
    let active: Vec<_> = active_candidates
        .into_iter()
        .filter(|sib| matches!(sib.state, SessionState::Running | SessionState::Waiting) || sib.retrying)
        .take(MAX_ACTIVE_SIBLINGS)
        .collect();
    if !active.is_empty() {
        lines.push("Active sibling sessions:".to_owned());
        for sib in active {
            let mut tags = Vec::new();
            tags.push(match sib.state {
                _ if sib.retrying => "retrying".to_owned(),
                SessionState::Running => "running".to_owned(),
                SessionState::Waiting => "waiting".to_owned(),
                SessionState::Done => "done".to_owned(),
                SessionState::Stopped => "stopped".to_owned(),
            });
            if let Some(branch) = sib.branch.as_deref().map(|b| clean_line(b, 40)).filter(|b| !b.is_empty()) {
                tags.push(format!("branch {branch}"));
            }
            let claims = session_claims(db, sib.id)?;
            if !claims.is_empty() {
                tags.push(format!("holding: {}", claims.join(", ")));
            }
            let title = clean_line(&sib.title, 70);
            lines.push(format!("- {} [{}] \"{}\"", sib.session_id.0, tags.join(", "), title));
        }
    }

    let recent_candidates =
        load_siblings(db, &meta.path, session_id, &["done", "stopped"], cutoff_ms, MAX_RECENT_SCAN)?;
    let mut recent_lines = Vec::new();
    for sib in recent_candidates {
        if sib.retrying {
            continue;
        }
        let items = load_effective_items(db, sib.id)?;
        let accepted = is_latest_answer_accepted(&items);
        let links = session_pr_links(db, sib.id)?;
        let has_work = accepted
            || sib.changes.as_ref().is_some_and(|c| c.files > 0)
            || sib.handed.as_ref().is_some_and(|h| h.files > 0)
            || !links.is_empty()
            || sib.ci.is_some();
        if !has_work {
            continue;
        }
        let mut tags = Vec::new();
        if accepted {
            tags.push("accepted".to_owned());
        } else {
            tags.push(match sib.state {
                SessionState::Done => "done".to_owned(),
                SessionState::Stopped => "stopped".to_owned(),
                _ => "finished".to_owned(),
            });
        }
        if let Some(changes) = &sib.changes
            && changes.files > 0
        {
            tags.push(format!("{} file{}", changes.files, if changes.files == 1 { "" } else { "s" }));
        }
        if let Some(pr_ci) = format_pr_and_ci(sib.ci.as_ref(), &links) {
            tags.push(pr_ci);
        }
        let title = clean_line(&sib.title, 65);
        let says = clean_line(&sib.says, 85);
        let summary_tail = if !says.is_empty() && !says.eq_ignore_ascii_case(&title) && says != "Done." {
            format!(" — {says}")
        } else {
            String::new()
        };
        recent_lines.push(format!("- {} [{}] \"{}\"{summary_tail}", sib.session_id.0, tags.join(", "), title));
        if recent_lines.len() >= MAX_RECENT_OUTCOMES {
            break;
        }
    }
    if !recent_lines.is_empty() {
        lines.push("Recent sibling outcomes:".to_owned());
        lines.extend(recent_lines);
    }

    let verified_checks = collect_verified_checks(db, &meta.path, session_id)?;
    if !verified_checks.is_empty() {
        let joined = verified_checks.into_iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", ");
        lines.push(format!("Observed passing checks: {joined}"));
    }

    let goals = other_open_goals(db, &meta.path, session)?;
    if !goals.is_empty() {
        let joined = goals.into_iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(", ");
        lines.push(format!("Other open goals: {joined}"));
    }

    if lines.is_empty() {
        return Ok(Vec::new());
    }
    if include_header {
        let header = match meta.slug.as_deref() {
            Some(slug) => format!("Project {} ({slug}):", clean_line(&meta.name, 50)),
            None => format!("Project {}:", clean_line(&meta.name, 50)),
        };
        lines.insert(0, header);
    }
    Ok(lines)
}

fn turn_item_window(items: &[super::Timed], session_turns: u64, target_turn: u64) -> &[super::Timed] {
    if target_turn == 0 {
        return &[];
    }
    let end_idx = if let Some(msg_idx) =
        items.iter().rposition(|t| matches!(&t.item, Item::Message { turn, .. } if *turn == target_turn))
    {
        msg_idx
    } else if target_turn == session_turns {
        items.len()
    } else {
        return &[];
    };

    let mut prev_boundary = 0usize;
    let mut prev_turn = 0u64;
    for (idx, timed) in items[..end_idx].iter().enumerate() {
        match &timed.item {
            Item::Message { turn: msg_turn, .. } if *msg_turn < target_turn => {
                prev_boundary = idx + 1;
                prev_turn = prev_turn.max(*msg_turn);
            }
            Item::Compacted { .. } => {
                let cmp_turn = prev_turn.saturating_add(1);
                if cmp_turn < target_turn {
                    prev_boundary = idx + 1;
                    prev_turn = cmp_turn;
                }
            }
            _ => {}
        }
    }

    let mut clamped_end = end_idx;
    let mut explicit_start = None;
    let mut said_indices = Vec::new();
    for (offset, timed) in items[prev_boundary..end_idx].iter().enumerate() {
        let idx = prev_boundary + offset;
        if let Item::Said { delivery, .. } = &timed.item {
            if let Some(d) = delivery
                && d.turn > 0
            {
                if d.turn == target_turn && explicit_start.is_none() {
                    explicit_start = Some(idx + 1);
                } else if d.turn > target_turn {
                    clamped_end = idx;
                    break;
                }
                continue;
            }
            said_indices.push(idx);
        }
    }

    let start_idx = if let Some(start) = explicit_start {
        start
    } else {
        let turns_delta = target_turn.saturating_sub(prev_turn).max(1);
        if prev_turn == 0 {
            if target_turn == 1 || said_indices.is_empty() {
                prev_boundary
            } else {
                let pick = (turns_delta as usize - 2).min(said_indices.len() - 1);
                said_indices[pick] + 1
            }
        } else if said_indices.is_empty() {
            prev_boundary
        } else {
            let pick = (turns_delta as usize - 1).min(said_indices.len() - 1);
            said_indices[pick] + 1
        }
    };

    if start_idx >= clamped_end { &[] } else { &items[start_idx..clamped_end] }
}
impl Store {
    /// Canonical project metadata for `session`, mapping worktree checkouts back to their origin
    /// project root so plugins and shared intelligence never split or collide on worktree paths.
    pub(crate) fn session_projects_meta(&self, session: &SessionId) -> Result<Vec<ProjectMeta>> {
        let id = row(session)?;
        let mut stmt = self.db.prepare(
            "SELECT COALESCE(sp.origin, sp.path), COALESCE(p.name, sp.name)
             FROM session_projects sp
             LEFT JOIN projects p ON p.path = COALESCE(sp.origin, sp.path)
             WHERE sp.session_id = ?1
             ORDER BY sp.position",
        )?;
        let rows = stmt
            .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (path, name) in rows {
            if seen.insert(path.clone()) {
                let slug = self.branches.get(&path).and_then(|r| r.slug.clone());
                out.push(ProjectMeta { path, name, slug });
            }
        }
        Ok(out)
    }

    /// All registered projects on this host with their canonical path, name, and GitHub slug.
    pub(crate) fn all_projects_meta(&self) -> Result<Vec<ProjectMeta>> {
        let mut stmt = self.db.prepare("SELECT path, name FROM projects ORDER BY id")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(path, name)| {
                let slug = self.branches.get(&path).and_then(|r| r.slug.clone());
                ProjectMeta { path, name, slug }
            })
            .collect())
    }

    /// Observed check commands (latest run per normalized command) executed during `turn` of `session`,
    /// preserving checks across mid-turn steers and automatic retry continuations while isolating
    /// earlier completed, compacted, or stopped turns.
    pub(crate) fn turn_checks(&self, session: &SessionId, turn: u64) -> Result<Vec<ObservedCheck>> {
        if turn == 0 {
            return Ok(Vec::new());
        }
        let id = row(session)?;
        let session_turns = self.turn(session).unwrap_or(turn);
        let items = load_effective_items(&self.db, id)?;
        let window = turn_item_window(&items, session_turns, turn);
        let mut raw_checks: Vec<(Option<String>, Option<String>, ObservedCheck)> = Vec::new();
        for timed in window {
            let Item::Step { detail: Some(detail), .. } = &timed.item else { continue };
            if detail.kind != Some(StepKind::Command) {
                continue;
            }
            let Some(raw_cmd) = detail.command.as_deref() else { continue };
            let Some(kind) = checks::check_kind(raw_cmd) else { continue };
            let Some(command) = checks::normalize_check_command(raw_cmd) else { continue };
            let passed = detail.status == StepStatus::Done && detail.exit_code == Some(0);
            let counts = checks::test_counts(detail, kind);
            raw_checks.push((
                detail.computer.clone(),
                detail.cwd.clone(),
                ObservedCheck {
                    kind,
                    command,
                    passed,
                    exit_code: detail.exit_code,
                    test_passed: counts.map(|(p, _)| p),
                    test_failed: counts.map(|(_, f)| f),
                },
            ));
        }
        // Keep only the latest run per (computer, cwd, normalized command) so red->green retries
        // reflect the final observed outcome.
        let mut seen = HashSet::new();
        let mut latest = Vec::new();
        for (computer, cwd, check) in raw_checks.into_iter().rev() {
            if seen.insert((computer, cwd, check.command.clone())) {
                latest.push(check);
            }
        }
        latest.reverse();
        Ok(latest)
    }

    /// Synthesizes a compact, reference-only project intelligence brief for `session` from observed
    /// sibling sessions, claims, recent accepted/finished outcomes, PR/CI state, verified check
    /// commands, and other open goals. Returns an empty string when no project context is observed.
    pub(crate) fn project_intelligence(&self, session: &SessionId) -> Result<String> {
        let projects = self.session_projects_meta(session)?;
        if projects.is_empty() {
            return Ok(String::new());
        }
        let session_id = row(session)?;
        let cutoff_ms = now_ms().saturating_sub(RECENT_WINDOW_MS);
        let multi = projects.len() > 1;
        let mut all_lines = Vec::new();
        for meta in projects.iter().take(MAX_PROJECTS) {
            let section = format_project_section(&self.db, meta, session, session_id, multi, cutoff_ms)?;
            if !section.is_empty() {
                if !all_lines.is_empty() {
                    all_lines.push(String::new());
                }
                all_lines.extend(section);
            }
        }
        if all_lines.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::new();
        for line in all_lines {
            let extra = if out.is_empty() { line.len() } else { line.len() + 1 };
            if out.chars().count() + extra > MAX_BRIEF_CHARS {
                break;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&line);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use alton_proto::{Project, PullRequest, StepDetail};

    use super::*;
    use crate::{
        projects::Folder,
        store::{Repository, Taken},
    };

    fn test_store(name: &str) -> (std::path::PathBuf, Store) {
        let path = std::env::temp_dir().join(format!("alton-intel-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = Store::open(&path).unwrap();
        (path, store)
    }

    fn add_project(store: &mut Store, name: &str, dir: &str, slug: Option<&str>) -> Project {
        let folder = Folder {
            path: std::path::PathBuf::from(dir),
            repository: true,
            branch: Some("main".into()),
            slug: slug.map(str::to_owned),
        };
        let event = store.add_project(name, &folder).unwrap();
        if let Some(slug) = slug {
            store.branches.insert(dir.to_owned(), Repository { branch: Some("main".into()), slug: Some(slug.into()) });
        }
        let Some(alton_proto::Event::Projects { projects, .. }) = event else { panic!("expected Projects") };
        projects.into_iter().find(|p| p.path == dir).unwrap()
    }

    fn start_session(store: &mut Store, title: &str, projects: &[Project]) -> SessionId {
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let alton_proto::Event::Session { session, .. } =
            store.start(title, "Starting", projects, taken, None).unwrap()
        else {
            panic!("expected Session")
        };
        session.id
    }

    #[test]
    fn project_intelligence_summarizes_active_siblings_accepted_work_checks_and_goals_with_project_isolation() {
        let (db_path, mut store) = test_store("summary");
        let proj_a = add_project(&mut store, "alton", "/code/acme/alton", Some("acme/alton"));
        let proj_b = add_project(&mut store, "alton (other)", "/code/other/alton", Some("other/alton"));

        // Sibling 1: active session holding a claim + passing check command.
        let s1 = start_session(&mut store, "Fix keyboard layout", std::slice::from_ref(&proj_a));
        store.claim(&s1, "iOS simulator", "Running layout verification").unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo test -p altond".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some(r#"/bin/zsh -lc "cargo test -p altond 2>&1""#.into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        output: Some("test result: ok. 5 passed; 0 failed; 0 ignored".into()),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        // Failing command must NOT show up as a verified passing check.
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo clippy".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo clippy".into()),
                        status: StepStatus::Failed,
                        exit_code: Some(101),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();

        // Sibling 2: finished and accepted session with changes + PR link + passing check.
        let s2 = start_session(&mut store, "Add verified completion", std::slice::from_ref(&proj_a));
        store
            .append(
                &s2,
                &Item::Step {
                    text: "make check".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("make check 2>&1".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        let (msg, _) = store
            .append(&s2, &Item::Message { text: "Added completion report.".into(), turn: 1 }, None)
            .unwrap()
            .unwrap();
        store.settle(&s2, SessionState::Done, "Added completion report.").unwrap();
        store.changes(&s2, &Changes { files: 3, turn: 1, projects: vec!["alton".into()] }).unwrap();
        store
            .link_github_item(
                &s2,
                &GitHubLink {
                    kind: GitHubKind::PullRequest,
                    number: 401,
                    title: "Verified completion".into(),
                    url: "https://github.com/acme/alton/pull/401".into(),
                    state: "open".into(),
                    repo: "acme/alton".into(),
                    head_sha: Some("abc1234".into()),
                    draft: false,
                },
            )
            .unwrap();
        store.review_completion(&s2, 1, msg.seq.0, 0, true).unwrap();

        // Sibling 3 in a DIFFERENT project with the same basename (`alton`) must be isolated!
        let s_other = start_session(&mut store, "Secret other repo work", std::slice::from_ref(&proj_b));
        store
            .append(
                &s_other,
                &Item::Step {
                    text: "pytest".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("pytest".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();

        // Open goal in project A not linked to s3.
        store.edit_goal(&proj_a.id, 0, alton_proto::GoalEdit::Create("Ship mobile sync".into())).unwrap();

        // New session in project A sees s1, s2, passing checks, and open goal — NOT s_other or failing clippy.
        let s3 = start_session(&mut store, "Implement shared intelligence", std::slice::from_ref(&proj_a));
        let brief = store.project_intelligence(&s3).unwrap();
        assert!(brief.contains("Active sibling sessions:"), "{brief}");
        assert!(
            brief.contains(&s1.0) && brief.contains("Fix keyboard layout") && brief.contains("holding: iOS simulator"),
            "{brief}"
        );
        assert!(brief.contains("Recent sibling outcomes:"), "{brief}");
        assert!(
            brief.contains(&s2.0)
                && brief.contains("accepted")
                && brief.contains("3 files")
                && brief.contains("PR #401 open"),
            "{brief}"
        );
        assert!(brief.contains("`cargo test -p altond`") && brief.contains("`make check`"), "{brief}");
        assert!(!brief.contains("cargo clippy"), "failing check excluded: {brief}");
        assert!(brief.contains("Ship mobile sync"), "{brief}");
        assert!(
            !brief.contains("Secret other repo work") && !brief.contains("pytest"),
            "other project isolated: {brief}"
        );

        // Just-chat session gets an empty brief.
        let chat = start_session(&mut store, "Just chatting", &[]);
        assert_eq!(store.project_intelligence(&chat).unwrap(), "");

        // Verify turn_checks keeps latest run after red->green retry.
        let checks = store.turn_checks(&s1, 1).unwrap();
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().any(|c| c.command == "cargo test -p altond" && c.passed && c.test_passed == Some(5)));
        assert!(checks.iter().any(|c| c.command == "cargo clippy" && !c.passed));

        // Verify session_projects_meta returns canonical path and slug.
        let meta = store.session_projects_meta(&s3).unwrap();
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].path, "/code/acme/alton");
        assert_eq!(meta[0].slug.as_deref(), Some("acme/alton"));

        // Failing CI shows up on sibling outcome.
        let ci = Ci {
            state: CiState::Failed,
            branch: "alton/w2".into(),
            commit: "abc1234".into(),
            failed: vec!["clippy".into()],
            url: "https://gh/1".into(),
            since_ms: 1,
            pr: Some(PullRequest { number: 401, url: "https://gh/pr/401".into() }),
        };
        store.keep_ci(&s2, &ci, std::path::Path::new("/code/acme/alton")).unwrap();
        let brief_ci = store.project_intelligence(&s3).unwrap();
        assert!(brief_ci.contains("PR #401 CI failed: clippy"), "{brief_ci}");

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn turn_checks_and_verified_checks_handle_steers_retries_compaction_and_later_failures() {
        let (db_path, mut store) = test_store("boundaries");
        let proj = add_project(&mut store, "alton", "/code/acme/alton", Some("acme/alton"));
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };

        // Session 1: `cargo build` passes first, then fails later in the same session -> must NOT be advertised!
        // Meanwhile `cd /Users/ada/.alton/worktrees/w1/alton && cargo fmt --all --check` passes -> normalized portable check!
        let s1 = start_session(&mut store, "Check regressions", std::slice::from_ref(&proj));
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo build".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo build".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        // Mid-turn steer during turn 1 (does not bump `turns`).
        let steer_said = Item::Said {
            delivery: None,
            text: "Also check fmt".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        store.steer(&s1, None, &steer_said, 0).unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo fmt".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cd /Users/ada/.alton/worktrees/w1/alton && cargo fmt --all --check 2>&1".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo build".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo build".into()),
                        status: StepStatus::Failed,
                        exit_code: Some(101),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store.append(&s1, &Item::Message { text: "Build regressed.".into(), turn: 1 }, None).unwrap();
        store.settle(&s1, SessionState::Done, "Build regressed.").unwrap();

        // Turn 1 checks include both pre-steer (overridden by post-steer build failure) and post-steer fmt!
        let t1_checks = store.turn_checks(&s1, 1).unwrap();
        assert_eq!(t1_checks.len(), 2, "{t1_checks:?}");
        assert!(t1_checks.iter().any(|c| c.command == "cargo fmt --all --check" && c.passed));
        assert!(t1_checks.iter().any(|c| c.command == "cargo build" && !c.passed));

        // Sibling session brief advertises `cargo fmt --all --check` (without dead worktree cd!) and NOT broken `cargo build`.
        let s2 = start_session(&mut store, "Follow-up session", std::slice::from_ref(&proj));
        let brief = store.project_intelligence(&s2).unwrap();
        assert!(brief.contains("`cargo fmt --all --check`"), "{brief}");
        assert!(!brief.contains("worktrees/w1"), "worktree path leaked: {brief}");
        assert!(!brief.contains("cargo build"), "later-broken check leaked: {brief}");

        // Now test Turn 2 -> automatic retry Turn 3 (`continues = true`) -> Compaction -> Turn 5 on s1.
        let turn2_said = Item::Said {
            delivery: None,
            text: "Fix build and test".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        store.again(&s1, turn2_said, "Starting", taken, None).unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "make check".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("make check".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store.settle(&s1, SessionState::Stopped, "Interrupted").unwrap();

        // Priority 4 automatic retry (`continues = true`: `Item::Step` moment, bumps turns to 3 without `Item::Said`).
        store
            .again(
                &s1,
                Item::Step { text: "Retrying turn".into(), moment: true, detail: None },
                "Retrying",
                taken,
                None,
            )
            .unwrap();
        store
            .append(
                &s1,
                &Item::Step {
                    text: "cargo test".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("cargo test".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        store.append(&s1, &Item::Message { text: "Recovered and passed.".into(), turn: 3 }, None).unwrap();
        store.settle(&s1, SessionState::Done, "Recovered and passed.").unwrap();

        // Turn 3 preserves `make check` from interrupted Turn 2 alongside `cargo test` from Turn 3, excluding Turn 1's `cargo fmt`.
        let t3_checks = store.turn_checks(&s1, 3).unwrap();
        let t3_cmds: Vec<&str> = t3_checks.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(t3_cmds, vec!["make check", "cargo test"]);

        // Compaction followed by a new turn does not leak pre-compaction checks.
        store
            .append_any(
                &s1,
                &Item::Compacted {
                    id: "c1".into(),
                    status: alton_proto::CompactionStatus::Completed,
                    trigger: alton_proto::CompactionTrigger::Manual,
                    before_tokens: Some(100),
                    after_tokens: Some(20),
                    summary: "Compacted".into(),
                    error: None,
                },
            )
            .unwrap();
        let post_cmp_said = Item::Said {
            delivery: None,
            text: "Quick Q&A after compaction".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        store.again(&s1, post_cmp_said, "Starting", taken, None).unwrap();
        let t_after = store.turn(&s1).unwrap();
        store.append(&s1, &Item::Message { text: "Answered.".into(), turn: t_after }, None).unwrap();
        assert!(store.turn_checks(&s1, t_after).unwrap().is_empty());

        // Sibling in retry backoff (`Stopped` with `recovery.waits()`) shows as `[retrying]` under
        // Active sibling sessions (not `[stopped]` under Recent sibling outcomes), and inline env
        // secrets in check commands never leak into `<project_context>` or `turn_checks`.
        let s_retry = start_session(&mut store, "Flaky worker", std::slice::from_ref(&proj));
        store
            .append(
                &s_retry,
                &Item::Step {
                    text: "cargo test".into(),
                    moment: false,
                    detail: Some(StepDetail {
                        kind: Some(StepKind::Command),
                        command: Some("OPENAI_API_KEY=sk-secret1234567890 cargo test --lib".into()),
                        status: StepStatus::Done,
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                },
                None,
            )
            .unwrap();
        let retry_checks = store.turn_checks(&s_retry, 1).unwrap();
        assert_eq!(retry_checks.len(), 1);
        assert_eq!(retry_checks[0].command, "cargo test --lib");
        store.settle(&s_retry, SessionState::Stopped, "Overloaded").unwrap();
        store
            .set_recovery(
                &s_retry,
                Some(&alton_proto::Recovery {
                    turn: 1,
                    attempts: 1,
                    limit: 2,
                    why: "Overloaded".into(),
                    retry_ms: u64::MAX / 2,
                    given_up: false,
                }),
            )
            .unwrap();

        let intel = store.project_intelligence(&s1).unwrap();
        assert!(intel.contains(&format!("- {} [retrying] \"Flaky worker\"", s_retry.0)), "{intel}");
        assert!(!intel.contains(&format!("- {} [stopped]", s_retry.0)), "{intel}");
        assert!(intel.contains("`cargo test --lib`") && !intel.contains("sk-secret"), "{intel}");

        let _ = std::fs::remove_file(&db_path);
    }
}
