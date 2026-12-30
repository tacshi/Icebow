//! Structured parsing and human naming for plugin-originated session prompts.

use crate::{SessionSummary, valid_plugin_id};

/// Parses a plugin-originated prompt formatted as `[Plugin `<id>`]\n\n<body>` (or with a single
/// newline). Returns `(plugin_id, trimmed_body)` only when `<id>` is a valid plugin identifier and
/// the body is non-empty, leaving ordinary user text untouched.
pub fn parse_plugin_message(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start();
    let (first_line, rest) = trimmed.split_once('\n')?;
    let header = first_line.trim();
    let id = header.strip_prefix("[Plugin `")?.strip_suffix("`]")?;
    if !valid_plugin_id(id) {
        return None;
    }
    let body = rest.trim();
    (!body.is_empty()).then_some((id, body))
}

/// Strips a leading `[Plugin `<id>`]` wire prefix from `text`, returning the clean prompt body for
/// titles, search excerpts, copy actions, and navigation bars.
pub fn clean_plugin_title(text: &str) -> &str {
    parse_plugin_message(text).map_or(text, |(_, body)| body)
}

/// Strips both `[Plugin `<id>`]` wire prefixes and scheduled-run wire scaffolding from `text`
/// for clean titles, search excerpts, copy actions, and timeline marks.
pub fn clean_message_text(text: &str) -> &str {
    super::schedule_message::clean_scheduled_prompt(clean_plugin_title(text))
}

impl SessionSummary {
    /// Session title with any leading `[Plugin `<id>`]` or scheduled-run wire prefix stripped and
    /// outer whitespace trimmed (may be empty if the session has no title yet).
    pub fn clean_title(&self) -> &str {
        clean_message_text(&self.title).trim()
    }

    /// Human-readable session title with any leading `[Plugin `<id>`]` prefix stripped, falling
    /// back to the session's id when the title is blank.
    pub fn display_title(&self) -> &str {
        let cleaned = self.clean_title();
        if cleaned.is_empty() { self.id.0.as_str() } else { cleaned }
    }
}

/// Returns the originating plugin identifier for a session started by a plugin (or by a
/// plugin-managed schedule), working both before and after the session's title is auto-renamed
/// (`session.asked` preserves the opening prompt).
pub fn session_plugin_origin(session: &SessionSummary) -> Option<&str> {
    session
        .asked
        .as_deref()
        .and_then(parse_plugin_message)
        .or_else(|| parse_plugin_message(&session.title))
        .map(|(plugin, _)| plugin)
        .or_else(|| session.schedule.as_ref().and_then(|s| s.plugin.as_deref()).filter(|id| valid_plugin_id(id)))
}

/// Concise human display name for a plugin identifier (`discord` → `Discord`, `ops-pulse` → `Ops Pulse`).
pub fn plugin_short_name(plugin_id: &str) -> String {
    let clean = plugin_id.trim();
    match clean.to_ascii_lowercase().as_str() {
        "github" => return "GitHub".to_owned(),
        "gitlab" => return "GitLab".to_owned(),
        "codeberg" => return "Codeberg".to_owned(),
        "bitbucket" => return "Bitbucket".to_owned(),
        "gitea" => return "Gitea".to_owned(),
        "forgejo" => return "Forgejo".to_owned(),
        "google" => return "Google".to_owned(),
        "microsoft" => return "Microsoft".to_owned(),
        "linear" => return "Linear".to_owned(),
        "slack" => return "Slack".to_owned(),
        "notion" => return "Notion".to_owned(),
        "atlassian" => return "Atlassian".to_owned(),
        "figma" => return "Figma".to_owned(),
        "discord" => return "Discord".to_owned(),
        "cloudflare" => return "Cloudflare".to_owned(),
        "openai" => return "OpenAI".to_owned(),
        "mobile-ota" => return "Mobile OTA".to_owned(),
        "tv-remote" => return "TV Remote".to_owned(),
        "azure-devops" => return "Azure DevOps".to_owned(),
        "preview-tunnel" => return "Preview Tunnel".to_owned(),
        _ => {}
    }
    clean
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionId, SessionState};

    fn sample_session(title: &str, asked: Option<&str>) -> SessionSummary {
        SessionSummary {
            id: SessionId("w-0j925y".into()),
            title: title.into(),
            asked: asked.map(str::to_owned),
            projects: Vec::new(),
            project_paths: Vec::new(),
            state: SessionState::Done,
            says: String::new(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
        }
    }

    #[test]
    fn parses_plugin_messages_and_ignores_ordinary_or_invalid_text() {
        assert_eq!(
            parse_plugin_message("[Plugin `discord`]\n\nCan you hear me?"),
            Some(("discord", "Can you hear me?"))
        );
        assert_eq!(
            parse_plugin_message("  [Plugin `ops-pulse`]\r\nCheck nightly build"),
            Some(("ops-pulse", "Check nightly build"))
        );
        assert_eq!(parse_plugin_message("[Plugin `discord`]\n\n   "), None);
        assert_eq!(parse_plugin_message("[Plugin `BAD ID`]\n\nHello"), None);
        assert_eq!(parse_plugin_message("[Plugin `discord`] inline without newline"), None);
        assert_eq!(parse_plugin_message("Can you hear me?"), None);
    }

    #[test]
    fn detects_origin_and_cleans_titles_for_renamed_and_unrenamed_sessions() {
        let unrenamed = sample_session("[Plugin `discord`]\n\nCan you hear me?", None);
        assert_eq!(session_plugin_origin(&unrenamed), Some("discord"));
        assert_eq!(clean_plugin_title(&unrenamed.title), "Can you hear me?");
        assert_eq!(unrenamed.clean_title(), "Can you hear me?");
        assert_eq!(unrenamed.display_title(), "Can you hear me?");

        let blank = sample_session("   ", Some("[Plugin `discord`]\n\nHi"));
        assert_eq!(blank.clean_title(), "");
        assert_eq!(blank.display_title(), "w-0j925y");

        let renamed = sample_session(
            "Fix Discord plugin mention bug fixing",
            Some("[Plugin `discord`]\n\nCan you fix bugs directly from my mention?"),
        );
        assert_eq!(session_plugin_origin(&renamed), Some("discord"));
        assert_eq!(clean_plugin_title(&renamed.title), "Fix Discord plugin mention bug fixing");
        assert_eq!(renamed.display_title(), "Fix Discord plugin mention bug fixing");

        let local = sample_session("Normal local session", None);
        assert_eq!(session_plugin_origin(&local), None);
        assert_eq!(clean_plugin_title(&local.title), "Normal local session");
        assert_eq!(local.display_title(), "Normal local session");

        // Desktop/push notifications must also strip raw `[Plugin `id`]` prefixes.
        let mut notices = crate::notice::Seen::default();
        let mut running = unrenamed.clone();
        running.state = SessionState::Running;
        assert!(notices.heard("k", &running).is_none());
        let mut done = unrenamed;
        done.state = SessionState::Done;
        let (_, notice) = notices.heard("k", &done).expect("done notice");
        assert_eq!(notice.title, "Can you hear me?");
    }

    #[test]
    fn formats_concise_plugin_short_names() {
        assert_eq!(plugin_short_name("discord"), "Discord");
        assert_eq!(plugin_short_name("github"), "GitHub");
        assert_eq!(plugin_short_name("mobile-ota"), "Mobile OTA");
        assert_eq!(plugin_short_name("ops-pulse"), "Ops Pulse");
        assert_eq!(plugin_short_name("my_custom_bot"), "My Custom Bot");
    }

    #[test]
    fn clean_message_text_strips_both_plugin_and_schedule_scaffolding() {
        let combined = "[Plugin `linear`]\n\n[Previous scheduled run (1d ago): Triaged 2 issues.]\n\nReview new issues.\n\n[Scheduled check: call `schedule_status` with `quiet: true`.]";
        assert_eq!(clean_message_text(combined), "Review new issues.");
    }
}
