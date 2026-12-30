//! Structured provenance and prompt-scaffolding parsing for scheduled sessions.

use serde::{Deserialize, Serialize};

use crate::{SessionSummary, When};

/// Structured metadata for a session started by a schedule, persisted on the host and synced
/// across paired devices so scheduled sessions remain distinguishable even after renaming or
/// editing the schedule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSchedule {
    /// Schedule identifier on its host (may be empty if unavailable).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Schedule display title at the time this run started.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Schedule cadence snapshot at the time this run started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// Plugin identifier if a plugin owns this schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

/// Previous-run memory note prepended by `Memory::LastSummary`:
/// `[Previous scheduled run (11h ago): <summary>]` (or without the parenthesized age).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviousRunNote<'a> {
    /// Relative age captured when the run started (e.g. `"11h ago"`), if present.
    pub ago: Option<&'a str>,
    /// Summary text from the previous completed run.
    pub summary: &'a str,
}

/// Result of parsing Icebow's scheduled-run wire scaffolding out of a prompt message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedScheduledPrompt<'a> {
    pub previous_run: Option<PreviousRunNote<'a>>,
    pub body: &'a str,
    pub has_quiet_check: bool,
}

impl ParsedScheduledPrompt<'_> {
    /// Whether any scheduled-run wire scaffolding was recognized and separated from `body`.
    pub const fn has_scaffolding(&self) -> bool {
        self.previous_run.is_some() || self.has_quiet_check
    }
}

const PREV_PREFIX: &str = "[Previous scheduled run";
const QUIET_PREFIX: &str = "[Scheduled check:";

fn find_previous_run_end(after_header: &str) -> Option<(&str, &str)> {
    // Track nested `[` / `]` brackets starting at depth 1 (for the outer `[Previous scheduled run`)
    // so summaries containing `[PR #813]` followed by a blank line cannot terminate the header
    // prematurely. Prefer a paragraph break (`\r\n\r\n` / `\n\n`), falling back to a single
    // newline, and finally to an unbalanced-bracket scan if a summary was clipped mid-bracket.
    let mut depth: usize = 1;
    let mut single_line: Option<(&str, &str)> = None;
    for (i, &b) in after_header.as_bytes().iter().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => {
                if depth > 1 {
                    depth -= 1;
                } else {
                    let after = &after_header[i + 1..];
                    if let Some(rest) = after.strip_prefix("\r\n\r\n").or_else(|| after.strip_prefix("\n\n")) {
                        return Some((&after_header[..i], rest));
                    }
                    if single_line.is_none()
                        && let Some(rest) = after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n'))
                    {
                        single_line = Some((&after_header[..i], rest));
                    }
                }
            }
            _ => {}
        }
    }
    if single_line.is_some() {
        return single_line;
    }
    ["\r\n\r\n", "\n\n", "\r\n", "\n"].into_iter().find_map(|sep| {
        let needle = format!("]{sep}");
        let idx = after_header.find(&needle)?;
        Some((&after_header[..idx], &after_header[idx + needle.len()..]))
    })
}

fn strip_previous_run(text: &str) -> Option<(PreviousRunNote<'_>, &str)> {
    let trimmed = text.trim_start();
    let after_prefix = trimmed.strip_prefix(PREV_PREFIX)?;
    let (ago, after_header) = if let Some(with_paren) = after_prefix.strip_prefix(" (") {
        let (age, rest) = with_paren.split_once("): ")?;
        let age = age.trim();
        ((!age.is_empty()).then_some(age), rest)
    } else {
        (None, after_prefix.strip_prefix(": ")?)
    };

    let (summary_raw, rest_raw) = find_previous_run_end(after_header)?;

    let summary = summary_raw.trim();
    let rest = rest_raw.trim_start();
    if summary.is_empty() || rest.is_empty() {
        return None;
    }
    Some((PreviousRunNote { ago, summary }, rest))
}

fn strip_quiet_check(text: &str) -> Option<&str> {
    let trimmed = text.trim_end();
    if !trimmed.ends_with(']') {
        return None;
    }
    let idx = trimmed.rfind(QUIET_PREFIX)?;
    let tail = &trimmed[idx..];
    // Require the real `schedule_status` directive so ordinary user prose mentioning
    // `[Scheduled check: ...]` is never altered.
    if !tail.contains("schedule_status") {
        return None;
    }
    let before = &trimmed[..idx];
    if !before.ends_with('\n') {
        return None;
    }
    let body = before.trim_end();
    (!body.is_empty()).then_some(body)
}

/// Parses optional leading `[Previous scheduled run ...]` context and trailing
/// `[Scheduled check: ...]` machine instructions out of a scheduled prompt, leaving ordinary
/// user text untouched.
pub fn parse_scheduled_prompt(text: &str) -> ParsedScheduledPrompt<'_> {
    let (previous_run, mut body) = match strip_previous_run(text) {
        Some((prev, rest)) => (Some(prev), rest),
        None => (None, text),
    };
    let has_quiet_check = match strip_quiet_check(body) {
        Some(cleaned) => {
            body = cleaned;
            true
        }
        None => false,
    };
    ParsedScheduledPrompt { previous_run, body, has_quiet_check }
}

/// Strips scheduled-run wire scaffolding (`[Previous scheduled run ...]` and
/// `[Scheduled check: ...]`) from `text`, returning the clean human prompt body.
pub fn clean_scheduled_prompt(text: &str) -> &str {
    parse_scheduled_prompt(text).body
}

impl SessionSummary {
    /// Whether this session was started by a schedule (either via structured `schedule` metadata
    /// or, for older hosts, recognizable scheduled-run prompt scaffolding).
    pub fn is_scheduled(&self) -> bool {
        self.schedule.is_some()
            || self.asked.as_deref().is_some_and(|asked| parse_scheduled_prompt(asked).has_scaffolding())
            || parse_scheduled_prompt(&self.title).has_scaffolding()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_previous_run_and_quiet_check_scaffolding() {
        let raw = "[Previous scheduled run (11h ago): The latest full run on main (52588622121) failed only in [PR #813], so nothing was changed.]\n\n\
                   The latest full run of Icebow's checks on main failed. Find out why, fix it, and open one pull request.\n\n\
                   [Scheduled check: if everything is clear and needs no attention, call `schedule_status` with `quiet: true` and a one-sentence `summary` before finishing so Icebow skips notifications and archives this session quietly.]";
        let parsed = parse_scheduled_prompt(raw);
        assert!(parsed.has_scaffolding());
        assert!(parsed.has_quiet_check);
        assert_eq!(
            parsed.previous_run,
            Some(PreviousRunNote {
                ago: Some("11h ago"),
                summary: "The latest full run on main (52588622121) failed only in [PR #813], so nothing was changed.",
            })
        );
        assert_eq!(
            parsed.body,
            "The latest full run of Icebow's checks on main failed. Find out why, fix it, and open one pull request."
        );
        assert_eq!(clean_scheduled_prompt(raw), parsed.body);
    }

    #[test]
    fn parses_previous_run_without_age_and_ignores_ordinary_messages() {
        let no_age = "[Previous scheduled run: All 42 checks passed.]\n\nRun nightly tests.";
        let parsed = parse_scheduled_prompt(no_age);
        assert_eq!(parsed.previous_run, Some(PreviousRunNote { ago: None, summary: "All 42 checks passed." }));
        assert_eq!(parsed.body, "Run nightly tests.");
        assert!(!parsed.has_quiet_check);

        let ordinary = "Check the status.\n\n[Scheduled check: looks fine to me]";
        let untouched = parse_scheduled_prompt(ordinary);
        assert!(!untouched.has_scaffolding());
        assert_eq!(untouched.body, ordinary);

        let plain = "Fix main's checks";
        assert_eq!(clean_scheduled_prompt(plain), plain);
    }

    #[test]
    fn multi_paragraph_previous_run_summary_with_brackets_does_not_leak_into_body() {
        let raw = "[Previous scheduled run (11h ago): Opened a fix in [PR #813]\n\nWindows is still red.]\n\n\
                   Check main's latest run.";
        let parsed = parse_scheduled_prompt(raw);
        assert_eq!(
            parsed.previous_run,
            Some(PreviousRunNote {
                ago: Some("11h ago"),
                summary: "Opened a fix in [PR #813]\n\nWindows is still red.",
            })
        );
        assert_eq!(parsed.body, "Check main's latest run.");

        // A clipped summary containing an unclosed `[` still falls back to `]\n\n`.
        let clipped = "[Previous scheduled run (2h ago): Opened a fix in [PR #813\u{2026}]\n\nCheck main.";
        let parsed_clipped = parse_scheduled_prompt(clipped);
        assert_eq!(
            parsed_clipped.previous_run,
            Some(PreviousRunNote { ago: Some("2h ago"), summary: "Opened a fix in [PR #813\u{2026}" })
        );
        assert_eq!(parsed_clipped.body, "Check main.");
    }
}
