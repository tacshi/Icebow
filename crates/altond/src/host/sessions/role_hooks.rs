//! Role hooks: a `@role` that sets itself going when the main session's turn changes files or its
//! agent puts forward a plan. Offered, it leaves a one-tap card in the timeline; auto, it runs in
//! its sidecar at once (or offers instead while it has no agent). Sidecars never fire hooks, a
//! session can pause its own, and a diff a role was already shown is not shown to it again.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::Arc,
};

use alton_proto::{InvokeRole, Item, RoleHookEvent, RoleHookMode, RoleSpec, SessionId};
use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};

use super::Sessions;
use crate::{
    files,
    host::{
        setup::roles,
        shared::{Change, Screen, Shared},
    },
};

/// Prefix marking an internal conflict-merge wake where a review hook need not run until
/// substantive code changes follow.
const ALTON_CONFLICT_WAKE: &str = "(Alton PR Watch)\nPR #";

impl Sessions {
    /// After a turn ends done: the roles hooked to a turn that changed files, unless it changed
    /// none, Alton itself woke it, or the session is a sidecar or has its hooks paused.
    pub(super) fn role_hooks_turn_ended(self: &Arc<Self>, session: &SessionId, turn: u64) {
        let (host, session) = (Arc::clone(self), session.clone());
        tokio::task::spawn_blocking(move || {
            // A hook that cannot fire leaves the turn as it ended: nothing to tell the person.
            let _ = host.after_turn(&session, turn);
        });
    }

    /// When the agent puts forward `plan`: the roles hooked to plans.
    pub(super) fn role_hooks_planned(self: &Arc<Self>, session: &SessionId, plan: &str) {
        if plan.trim().is_empty() {
            return;
        }
        let (host, session, plan) = (Arc::clone(self), session.clone(), plan.trim().to_owned());
        tokio::task::spawn_blocking(move || {
            let hooked = host.hooked(&session, RoleHookEvent::OnPlanProposal).unwrap_or_default();
            for (handle, spec, mode) in hooked {
                let asked = spec.default_ask.trim();
                let asked = if asked.is_empty() { "Stress-test this plan before it is approved." } else { asked };
                let ask = format!("{asked}\n\nThe plan the main session's agent put forward:\n\n{plan}");
                let why = "The agent put forward a plan";
                host.set_going(&session, RoleHookEvent::OnPlanProposal, (&handle, &spec, mode), why, ask);
            }
        });
    }

    /// When PR Watch sees CI checks fail on the session's PR: automatically starts roles hooked
    /// to `OnCiFail` in `Auto` mode. Roles in `Offer` mode are surfaced directly on PR Watch's
    /// unified `CI failed` offer card rather than emitting a second timeline card.
    pub(in crate::host) fn role_hooks_ci_failed(
        self: &Arc<Self>,
        session: SessionId,
        pr: u64,
        failed: Vec<String>,
        url: String,
        head_sha: String,
        folder: PathBuf,
    ) {
        let host = Arc::clone(self);
        tokio::spawn(async move {
            let hooked = auto_ci_roles(host.hooked(&session, RoleHookEvent::OnCiFail).unwrap_or_default());
            if hooked.is_empty() {
                return;
            }
            let mut hasher = DefaultHasher::new();
            pr.hash(&mut hasher);
            head_sha.hash(&mut hasher);
            failed.hash(&mut hasher);
            let fp = hasher.finish();
            let pending: Vec<_> = hooked
                .into_iter()
                .filter(|(handle, _)| {
                    note_hook_diff(&host.shared, &session, &format!("{handle}:ci"), fp).unwrap_or(false)
                })
                .collect();
            if pending.is_empty() {
                return;
            }
            let log_tail = if !head_sha.is_empty() && !folder.as_os_str().is_empty() {
                files::github::ci_logs(&folder, &head_sha, failed.first().map(String::as_str), Some(120))
                    .await
                    .ok()
                    .map(|log| cap_tail(&log, 6_000))
            } else {
                None
            };
            tokio::task::spawn_blocking(move || {
                for (handle, spec) in pending {
                    let asked = spec.default_ask.trim();
                    let asked = if asked.is_empty() {
                        "Diagnose the failing CI check and identify the root cause."
                    } else {
                        asked
                    };
                    let ask = format_ci_failure_prompt(asked, pr, &failed, &url, log_tail.as_deref());
                    let invoke =
                        InvokeRole { session: Some(session.clone()), role: handle, text: ask, ..InvokeRole::default() };
                    let _ = host.invoke_role(&invoke, Screen::Own);
                }
            });
        });
    }

    /// Pauses or resumes every role hook in `session`.
    pub(in crate::host) fn mute_role_hooks(&self, session: &SessionId, muted: bool) -> Result<()> {
        let event = self.shared.store().set_role_hooks_muted(session, muted)?;
        self.tell(Change::Shell(event));
        Ok(())
    }

    fn after_turn(self: &Arc<Self>, session: &SessionId, turn: u64) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else { return Ok(()) };
        let changed = summary.changes.as_ref().is_some_and(|changes| changes.turn == turn && changes.files > 0);
        if !changed || self.woken_by_alton(session)? {
            return Ok(());
        }
        let hooked = self.hooked(session, RoleHookEvent::AfterTurnWithChanges)?;
        if hooked.is_empty() {
            return Ok(());
        }
        let diff = Diff::of(&self.folders(session)?);
        let files = summary.changes.as_ref().map_or(0, |changes| changes.files);
        let why = format!(
            "Turn {turn} changed {files} file{} ({} line{})",
            if files == 1 { "" } else { "s" },
            diff.lines,
            if diff.lines == 1 { "" } else { "s" },
        );
        for (handle, spec, mode) in hooked {
            let least = spec
                .hooks
                .iter()
                .find(|hook| hook.event == RoleHookEvent::AfterTurnWithChanges)
                .map_or(0, |hook| hook.min_changed_lines);
            if diff.lines < least || !note_hook_diff(&self.shared, session, &handle, diff.hash)? {
                continue;
            }
            let asked = spec.default_ask.trim();
            let asked = if asked.is_empty() { "Review the latest changes." } else { asked };
            let ask = format!("{asked}\n\n(After turn {turn} of the main session, which changed {files} files.)");
            self.set_going(session, RoleHookEvent::AfterTurnWithChanges, (&handle, &spec, mode), &why, ask);
        }
        Ok(())
    }

    /// The roles hooked to `event` in `session`, with how they answer it; none in a sidecar or a
    /// session whose hooks are paused, so a role never sets another going.
    fn hooked(&self, session: &SessionId, event: RoleHookEvent) -> Result<Vec<(String, RoleSpec, RoleHookMode)>> {
        let Some(summary) = self.store().summary(session)? else { return Ok(Vec::new()) };
        if summary.role.is_some() || summary.role_hooks_muted {
            return Ok(Vec::new());
        }
        let file = roles::load(self.shared.home())?;
        Ok(file
            .roles
            .into_iter()
            .filter_map(|(handle, spec)| {
                let mode = spec.hook_mode(event);
                (mode != RoleHookMode::Off).then_some((handle, spec, mode))
            })
            .collect())
    }

    /// Whether the turn just ended was solely an automatic conflict-resolution merge rather than
    /// user or review-driven work.
    pub(super) fn woken_by_alton(&self, session: &SessionId) -> Result<bool> {
        let conversation = self.store().conversation(session)?;
        let last_said = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Said { text, .. } => {
                let trimmed = text.trim_start();
                Some(trimmed.starts_with(ALTON_CONFLICT_WAKE) && trimmed.contains("has merge conflicts with `origin/"))
            }
            _ => None,
        });
        Ok(last_said.unwrap_or(false))
    }

    /// Runs the role at once when it is set to and has an agent; otherwise, or when running it
    /// fails, offers it.
    fn set_going(
        self: &Arc<Self>,
        session: &SessionId,
        event: RoleHookEvent,
        (handle, spec, mode): (&str, &RoleSpec, RoleHookMode),
        why: &str,
        ask: String,
    ) {
        let has_agent = spec.agent.as_deref().is_some_and(|agent| !agent.trim().is_empty());
        if mode == RoleHookMode::Auto && has_agent {
            let invoke = InvokeRole {
                session: Some(session.clone()),
                role: handle.to_owned(),
                text: ask.clone(),
                ..InvokeRole::default()
            };
            // Running it can fail (its agent gone, say): then it is offered instead.
            if self.invoke_role(&invoke, Screen::Own).is_ok() {
                return;
            }
        }
        let offer =
            Item::RoleOffer { handle: handle.to_owned(), label: spec.label.clone(), event, why: why.to_owned(), ask };
        if let Ok(Some((timed, event))) = self.store().append_any(session, &offer) {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
    }
}

fn auto_ci_roles(hooked: Vec<(String, RoleSpec, RoleHookMode)>) -> Vec<(String, RoleSpec)> {
    hooked
        .into_iter()
        .filter_map(|(handle, spec, mode)| (mode == RoleHookMode::Auto).then_some((handle, spec)))
        .collect()
}

fn cap_tail(text: &str, max_bytes: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut start = trimmed.len().saturating_sub(max_bytes);
    while start < trimmed.len() && !trimmed.is_char_boundary(start) {
        start += 1;
    }
    format!("…\n{}", &trimmed[start..])
}

fn format_ci_failure_prompt(asked: &str, pr: u64, failed: &[String], url: &str, log_tail: Option<&str>) -> String {
    let mut out = format!("{asked}\n\nPR #{pr}");
    if !url.is_empty() {
        out.push_str(&format!(" ({url})"));
    }
    if !failed.is_empty() {
        out.push_str(&format!("\nFailed checks: {}", failed.join(", ")));
    }
    if let Some(logs) = log_tail.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("\n\nFailing log tail:\n```\n{}\n```", logs.trim()));
    }
    out
}

/// The working trees' changes, as a role hook weighs them: a fingerprint to tell a diff already
/// shown from a new one, and how many lines changed (new files counted whole).
struct Diff {
    hash: u64,
    lines: u32,
}

impl Diff {
    fn of(folders: &[PathBuf]) -> Self {
        let mut hasher = DefaultHasher::new();
        let mut lines = 0u32;
        for folder in folders.iter().filter(|folder| files::is_repository(folder)) {
            let diff = files::git_output(folder, &["diff", "HEAD"]).unwrap_or_default();
            diff.hash(&mut hasher);
            lines += diff
                .lines()
                .filter(|line| {
                    (line.starts_with('+') || line.starts_with('-'))
                        && !line.starts_with("+++")
                        && !line.starts_with("---")
                })
                .count() as u32;
            for path in
                files::git_output(folder, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default().lines()
            {
                let text = std::fs::read(folder.join(path)).unwrap_or_default();
                path.hash(&mut hasher);
                text.hash(&mut hasher);
                lines += text.iter().filter(|byte| **byte == b'\n').count() as u32;
            }
        }
        Self { hash: hasher.finish(), lines }
    }
}

/// Records the last diff hash shown to `role` in `session` in `session_role_hooks`, returning
/// `true` only when the hash is new or changed.
fn note_hook_diff(shared: &Shared, session: &SessionId, role: &str, hash: u64) -> Result<bool> {
    let id: i64 = session
        .0
        .strip_prefix('w')
        .and_then(|n| n.parse().ok())
        .with_context(|| format!("no session {}", session.0))?;
    let kept = hash.to_string();
    shared.store().write(|tx| {
        let was: Option<String> = tx
            .query_row(
                "SELECT diff FROM session_role_hooks WHERE session_id = ?1 AND role = ?2",
                params![id, role],
                |r| r.get(0),
            )
            .optional()?;
        if was.as_deref() == Some(kept.as_str()) {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO session_role_hooks (session_id, role, diff) VALUES (?1, ?2, ?3)
             ON CONFLICT (session_id, role) DO UPDATE SET diff = excluded.diff",
            params![id, role, kept],
        )?;
        Ok(true)
    })
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::{
        Diff, RoleHookMode, RoleSpec, SessionId, Shared, auto_ci_roles, cap_tail, format_ci_failure_prompt,
        note_hook_diff,
    };

    #[test]
    fn ci_fail_hooks_only_auto_run_auto_mode_and_skip_offer_cards() {
        let roles = vec![
            ("debugger".into(), RoleSpec::default(), RoleHookMode::Offer),
            ("auto-dbg".into(), RoleSpec::default(), RoleHookMode::Auto),
            ("off-dbg".into(), RoleSpec::default(), RoleHookMode::Off),
        ];
        let running: Vec<String> = auto_ci_roles(roles).into_iter().map(|(h, _)| h).collect();
        assert_eq!(running, vec!["auto-dbg"]);
    }

    #[test]
    fn ci_failure_prompt_includes_pr_checks_and_capped_log_tail() {
        let prompt = format_ci_failure_prompt(
            "Diagnose the failure.",
            170,
            &["cargo-test".into(), "clippy".into()],
            "https://github.com/tacshi/Alton/pull/170",
            Some("assertion failed at line 42"),
        );
        assert!(prompt.contains("Diagnose the failure."));
        assert!(prompt.contains("PR #170 (https://github.com/tacshi/Alton/pull/170)"));
        assert!(prompt.contains("Failed checks: cargo-test, clippy"));
        assert!(prompt.contains("assertion failed at line 42"));

        let capped = cap_tail("αβγδεζηθικ", 6);
        assert!(capped.starts_with('…'));
        assert!(capped.ends_with("ικ"));
    }

    #[test]
    fn a_diff_counts_changed_and_new_lines_and_tells_a_new_diff_from_one_seen() {
        let repo = std::env::temp_dir().join(format!("alton-role-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let git =
            |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "first"]);

        let clean = Diff::of(std::slice::from_ref(&repo));
        assert_eq!(clean.lines, 0);
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:15\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "one\ntwo\n").unwrap();
        let changed = Diff::of(std::slice::from_ref(&repo));
        assert_eq!(changed.lines, 2 + 2, "a changed line is one out and one in; a new file counts whole");
        assert_ne!(changed.hash, clean.hash);
        assert_eq!(Diff::of(std::slice::from_ref(&repo)).hash, changed.hash);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn note_hook_diff_deduplicates_until_hash_changes() {
        let home = std::env::temp_dir().join(format!("alton-hook-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let session = SessionId("w5".into());

        assert!(note_hook_diff(&shared, &session, "reviewer", 111).unwrap());
        assert!(!note_hook_diff(&shared, &session, "reviewer", 111).unwrap());
        assert!(note_hook_diff(&shared, &session, "reviewer", 222).unwrap());
        assert!(note_hook_diff(&shared, &session, "security", 111).unwrap());

        let _ = std::fs::remove_dir_all(&home);
    }
}
