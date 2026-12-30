//! Structured parsing and classification of agent executor and transport errors shared between
//! `icebowd` (to detect and recover from prose-emitted executor failures) and `icebow` (to render
//! clear, calm error cards without raw internal URLs or typed warning glyphs).

/// Semantic category of an agent execution or connection failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentErrorKind {
    /// Network drop, VPN down, DNS failure, proxy/TLS error, or 502/503/504 service outage.
    Network,
    /// Geographic/region restriction (typically fixed by changing VPN or proxy region).
    Region,
    /// Authentication or sign-in failure (401, invalid_grant, signed out).
    Auth,
    /// Rate limit, overloaded backend, or temporary capacity exhaustion.
    RateLimit,
    /// Prompt or context window limit exceeded.
    ContextLimit,
    /// Missing or invalid model binding (`plan model not specified`, `unknown model key`).
    Model,
    /// Any other agent executor or runtime failure.
    Other,
}

/// Structured representation of an agent failure for both `Did::Failed` summaries and UI cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentError {
    pub kind: AgentErrorKind,
    /// Short, scannable heading in sentence case (no trailing period).
    pub title: String,
    /// Compact status badge (e.g. `"Service Unavailable"`, `"Timed out"`, `"DNS failed"`).
    pub badge: Option<String>,
    /// Calm, plain-language explanation and next recovery step.
    pub guidance: String,
    /// Sanitized hostname extracted from an embedded request URL, if any.
    pub host: Option<String>,
    /// Single-line URL-free summary suitable for `Recovery.why`, session lists, and notifications.
    pub summary: String,
    /// Raw technical detail (with any leading `⚠` stripped) for collapsible inspection and copy.
    pub detail: Option<String>,
    /// Whether automatically retrying the turn is worthwhile.
    pub retryable: bool,
}

impl AgentError {
    /// Whether this error represents exhausted usage/model quota rather than a transient burst limit.
    pub fn is_quota_exhausted(&self) -> bool {
        self.kind == AgentErrorKind::RateLimit && !self.retryable
    }

    /// Formats a concise single-line summary naming `agent` (e.g. `"agy"`) when known.
    pub fn summary_for(&self, agent: Option<&str>) -> String {
        let Some(agent) = agent.map(str::trim).filter(|name| !name.is_empty()) else {
            return self.summary.clone();
        };
        match self.kind {
            AgentErrorKind::Network => match self.badge.as_deref() {
                Some(badge) => format!("Couldn\u{2019}t reach {agent} ({badge}). {}", self.guidance),
                None => format!("Couldn\u{2019}t reach {agent}. {}", self.guidance),
            },
            AgentErrorKind::Region => {
                format!("{agent} isn\u{2019}t available in your current network region. {}", self.guidance)
            }
            AgentErrorKind::Auth => format!("{agent} couldn\u{2019}t authenticate. {}", self.guidance),
            AgentErrorKind::RateLimit if self.is_quota_exhausted() => {
                format!("{agent} reached its usage quota. {}", self.guidance)
            }
            AgentErrorKind::RateLimit => match self.badge.as_deref() {
                Some(badge) => format!("{agent} is temporarily busy ({badge}). {}", self.guidance),
                None => format!("{agent} is temporarily busy. {}", self.guidance),
            },
            AgentErrorKind::ContextLimit => {
                format!("This conversation exceeded {agent}\u{2019}s context limit. {}", self.guidance)
            }
            AgentErrorKind::Model => format!("{agent} couldn\u{2019}t use the selected model. {}", self.guidance),
            AgentErrorKind::Other => self.summary.clone(),
        }
    }
}

/// Parses an assistant message emitted as prose that is actually an ACP agent executor error
/// (such as `⚠ agent executor error: generating and executing: request failed: Post "https://...": Service Unavailable`
/// or `⚠ failed to construct executor: ...`), ignoring ordinary assistant prose that merely
/// discusses or quotes those strings.
pub fn parse_executor_error(text: &str) -> Option<AgentError> {
    let trimmed = text.trim();
    let after_glyph = trimmed.strip_prefix('\u{26a0}')?;
    let body = after_glyph.strip_prefix('\u{fe0f}').unwrap_or(after_glyph).trim();
    if body.is_empty() || body.contains("\n\n") {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    if !lower.starts_with("agent executor error:")
        && !lower.starts_with("failed to construct executor:")
        && !starts_with_rpc_status(body)
    {
        return None;
    }
    Some(classify_raw_error(body))
}

/// Whether `body` opens as a bare RPC status, which Antigravity also prints without its usual
/// `agent executor error:` prefix: `FAILED_PRECONDITION (code 400): ...`.
fn starts_with_rpc_status(body: &str) -> bool {
    let Some((status, rest)) = body.split_once(" (code ") else { return false };
    let named = status.len() > 2 && status.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
    let coded = rest
        .split_once("):")
        .is_some_and(|(code, _)| !code.is_empty() && code.len() <= 3 && code.bytes().all(|b| b.is_ascii_digit()));
    named && coded
}

/// Splits an assistant message that either is an ACP executor error or ends with a trailing
/// unquoted executor error (such as Antigravity appending `⚠ agent executor error: ...` directly
/// onto prose written earlier in the same turn). Returns `(leading_prose, error)` where
/// `leading_prose` is trimmed and empty when the entire message was the error.
pub fn split_executor_error(text: &str) -> Option<(&str, AgentError)> {
    if let Some(err) = parse_executor_error(text) {
        return Some(("", err));
    }
    let trimmed = text.trim();
    let idx = trimmed.rfind('\u{26a0}')?;
    let prefix = &trimmed[..idx];
    let tail = &trimmed[idx..];
    if tail.contains('`') {
        return None;
    }
    if prefix.chars().next_back().is_some_and(|c| matches!(c, '`' | '"' | '\'' | '(' | '[' | '<')) {
        return None;
    }
    if prefix.bytes().filter(|&b| b == b'`').count() % 2 == 1 {
        return None;
    }
    let err = parse_executor_error(tail)?;
    Some((prefix.trim_end(), err))
}

/// Parses a stopped-session `why` string into structured display metadata for the inline stopped
/// banner. Returns `None` for empty strings or deliberate user stops (`"Stopped by you."`) so
/// those keep the quiet neutral inline row.
pub fn parse_stopped_error(why: &str) -> Option<AgentError> {
    let trimmed = why.trim();
    if trimmed.is_empty() || trimmed == "Stopped by you." {
        return None;
    }
    if let Some(parsed) = parse_executor_error(trimmed) {
        return Some(parsed);
    }
    let lower = trimmed.to_ascii_lowercase();
    // Raw transport / Go HTTP / reqwest stream errors (e.g. from older hosts or JSON-RPC failures).
    if extract_http_request_error(trimmed).is_some()
        || lower.starts_with("agent executor error:")
        || lower.starts_with("failed to construct executor:")
        || lower.starts_with("the agent could not go on:")
    {
        let (base, retry_note) = split_trailing_retry_note(trimmed);
        let mut parsed = classify_raw_error(base);
        if let Some(note) = retry_note {
            parsed.guidance = format!("{} {note}", parsed.guidance);
            parsed.summary = format!("{} {note}", parsed.summary);
        }
        return Some(parsed);
    }

    // Already human-formatted failure strings from `icebowd` (e.g. `Did::Failed` or
    // `describe_executor_model_error`): lift any trailing raw technical parenthetical into the
    // collapsible `detail` drawer while keeping the clean message visible.
    let (visible, detail) = split_trailing_technical_detail(trimmed);
    let visible_lower = visible.to_ascii_lowercase();
    let (kind, default_title, default_badge) = classify_friendly_stopped(&visible_lower);
    let (title, badge, guidance) = split_friendly_head(visible, default_title, default_badge);
    let quota_exhausted = is_quota_exhausted_error(&visible_lower);
    Some(AgentError {
        kind,
        title,
        badge,
        guidance,
        host: extract_url_host(trimmed),
        summary: visible.to_owned(),
        detail: detail.map(str::to_owned),
        retryable: !quota_exhausted && (kind == AgentErrorKind::Network || kind == AgentErrorKind::RateLimit),
    })
}

/// Splits a human-formatted failure like `"Couldn’t reach agy (Service Unavailable). Check your VPN…"`
/// into a non-redundant `(title, badge, guidance)` tuple when the first sentence already names the
/// agent and cause, falling back to `default_title` and the full body otherwise.
fn split_friendly_head(
    visible: &str,
    default_title: String,
    default_badge: Option<String>,
) -> (String, Option<String>, String) {
    let trimmed = visible.trim();
    if let Some(rest) = trimmed.strip_prefix("Interrupted:") {
        return (default_title, default_badge, ensure_sentence(rest.trim()));
    }
    if let Some((first, rest)) = trimmed.split_once(". ") {
        let rest = rest.trim();
        let first = first.trim();
        if !rest.is_empty() && !first.is_empty() && first.chars().count() <= 80 {
            if let Some(open) = first.rfind(" (")
                && first.ends_with(')')
            {
                let head = first[..open].trim();
                let paren = first[open + 2..first.len() - 1].trim();
                if !head.is_empty() && !paren.is_empty() && paren.chars().count() <= 32 {
                    return (head.to_owned(), Some(paren.to_owned()), rest.to_owned());
                }
            }
            let first_lower = first.to_ascii_lowercase();
            if first_lower.starts_with("couldn\u{2019}t reach ")
                || first_lower.starts_with("couldn't reach ")
                || first_lower.contains("isn\u{2019}t available in your current network region")
                || first_lower.contains("couldn\u{2019}t authenticate")
                || first_lower.contains("reached its usage quota")
                || first_lower.contains("is temporarily busy")
                || first_lower.contains("context limit")
            {
                return (first.to_owned(), default_badge, rest.to_owned());
            }
        }
    }
    let guidance = strip_redundant_leading_title(trimmed, &default_title);
    (default_title, default_badge, if guidance.is_empty() { trimmed.to_owned() } else { guidance })
}

fn classify_raw_error(raw: &str) -> AgentError {
    let stripped = strip_executor_prefixes(raw);
    let (host, core) = match extract_http_request_error(stripped) {
        Some((host, reason)) => (host, reason),
        None => (extract_url_host(stripped), stripped),
    };
    let core = core.trim();
    let lower = raw.to_ascii_lowercase();
    let core_lower = core.to_ascii_lowercase();

    // 1. Model binding errors
    if lower.contains("plan model not specified")
        || (lower.contains("unknown model key ") && lower.contains("model not found"))
    {
        let title = "Model unavailable".to_owned();
        let badge = Some("Model error".to_owned());
        let guidance = "Pick another model or check your VPN and network connection, then try again.".to_owned();
        let summary = format!("{title}. {guidance}");
        return AgentError {
            kind: AgentErrorKind::Model,
            title,
            badge,
            guidance,
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: false,
        };
    }

    // 2. Region / geo restriction
    if is_region_error(&lower) {
        let title = "Unavailable in this region".to_owned();
        let badge = Some("Region blocked".to_owned());
        let guidance = "Switch your VPN or proxy region, then try again.".to_owned();
        let summary = format!("{title}. {guidance}");
        return AgentError {
            kind: AgentErrorKind::Region,
            title,
            badge,
            guidance,
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: false,
        };
    }

    // 3. Authentication
    if is_auth_error(&lower) {
        let title = "Sign-in required".to_owned();
        let badge = Some("Unauthenticated".to_owned());
        let guidance = "Sign in again in Settings \u{2192} Agents, then try again.".to_owned();
        let summary = format!("{title}. {guidance}");
        return AgentError {
            kind: AgentErrorKind::Auth,
            title,
            badge,
            guidance,
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: false,
        };
    }

    // 4. Context / prompt limit
    if is_context_limit_error(&lower) {
        let title = "Context limit reached".to_owned();
        let badge = Some("Too long".to_owned());
        let guidance = "Compact this session or start a new one, then try again.".to_owned();
        let summary = format!("{title}. {guidance}");
        return AgentError {
            kind: AgentErrorKind::ContextLimit,
            title,
            badge,
            guidance,
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: false,
        };
    }

    // 5. Quota exhaustion (non-retryable) vs transient rate limit / capacity
    if is_quota_exhausted_error(&lower) {
        let title = "Agent usage quota reached".to_owned();
        let badge = Some("Quota reached".to_owned());
        let guidance = "Wait for quota to reset or switch to another model or agent.".to_owned();
        let summary = format!("{title}. {guidance}");
        return AgentError {
            kind: AgentErrorKind::RateLimit,
            title,
            badge,
            guidance,
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: false,
        };
    }

    if is_rate_limit_error(&lower) {
        let badge = if lower.contains("overloaded") || lower.contains("capacity") {
            "Overloaded".to_owned()
        } else {
            "Rate limited".to_owned()
        };
        let title = "Agent service is busy".to_owned();
        let guidance = "Wait a moment and try again.".to_owned();
        let summary = format!("{title} ({badge}). {guidance}");
        return AgentError {
            kind: AgentErrorKind::RateLimit,
            title,
            badge: Some(badge),
            guidance,
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: true,
        };
    }

    // 6. Network / VPN / Service Unavailable
    if let Some((title, badge, guidance)) = classify_network_error(&core_lower, &lower) {
        let summary = format!("{title} ({badge}). {guidance}");
        return AgentError {
            kind: AgentErrorKind::Network,
            title: title.to_owned(),
            badge: Some(badge.to_owned()),
            guidance: guidance.to_owned(),
            host,
            summary,
            detail: Some(raw.to_owned()),
            retryable: true,
        };
    }

    // 7. Generic executor error — strip noisy URLs/prefixes so the body stays readable.
    let cleaned = ensure_sentence(strip_inline_urls(core).trim());
    let guidance =
        if cleaned.is_empty() { "The agent encountered an error while running this turn.".to_owned() } else { cleaned };
    let retryable = lower.contains("request failed")
        || lower.contains("internal server error")
        || lower.contains("status 500")
        || lower.contains("500 internal");
    let title = "Agent request failed".to_owned();
    let summary = format!("{title}: {guidance}");
    AgentError {
        kind: AgentErrorKind::Other,
        title,
        badge: None,
        guidance,
        host,
        summary,
        detail: Some(raw.to_owned()),
        retryable,
    }
}

fn classify_network_error(core_lower: &str, full_lower: &str) -> Option<(&'static str, &'static str, &'static str)> {
    const VPN_GUIDANCE: &str = "Check your VPN or network connection, then try again.";
    const PROXY_GUIDANCE: &str = "Check your VPN or proxy settings, then try again.";
    const TLS_GUIDANCE: &str = "Check your VPN, proxy, or system clock, then try again.";

    if core_lower.contains("proxyconnect") || full_lower.contains("proxyconnect") {
        return Some(("Couldn\u{2019}t connect through proxy", "Proxy error", PROXY_GUIDANCE));
    }
    if core_lower.contains("no such host") || core_lower.contains("lookup ") || full_lower.contains("no such host") {
        return Some(("Couldn\u{2019}t reach the agent service", "DNS failed", VPN_GUIDANCE));
    }
    if core_lower.contains("network is unreachable")
        || core_lower.contains("no route to host")
        || core_lower.contains("host is down")
    {
        return Some(("Network unreachable", "Offline", VPN_GUIDANCE));
    }
    if core_lower.contains("gateway timeout") || contains_http_status(core_lower, "504") {
        return Some(("Connection timed out", "Gateway Timeout", VPN_GUIDANCE));
    }
    if core_lower.contains("bad gateway") || contains_http_status(core_lower, "502") {
        return Some(("Couldn\u{2019}t reach the agent service", "Bad Gateway", VPN_GUIDANCE));
    }
    if core_lower.contains("service unavailable")
        || contains_http_status(core_lower, "503")
        || full_lower.contains("service unavailable")
    {
        return Some(("Couldn\u{2019}t reach the agent service", "Service Unavailable", VPN_GUIDANCE));
    }
    if core_lower.contains("tls")
        || core_lower.contains("handshake")
        || core_lower.contains("x509")
        || core_lower.contains("certificate")
    {
        return Some(("Secure connection failed", "TLS error", TLS_GUIDANCE));
    }
    if core_lower.contains("i/o timeout")
        || core_lower.contains("timed out")
        || core_lower.contains("deadline exceeded")
        || core_lower.contains("timeout")
    {
        return Some(("Connection timed out", "Timed out", VPN_GUIDANCE));
    }
    if core_lower.contains("connection refused") {
        return Some(("Couldn\u{2019}t reach the agent service", "Connection refused", PROXY_GUIDANCE));
    }
    if core_lower.contains("connection reset")
        || core_lower.contains("unexpected eof")
        || core_lower == "eof"
        || core_lower.ends_with(": eof")
        || core_lower.contains("broken pipe")
        || core_lower.contains("stream error")
        || core_lower.contains("stream disconnected")
        || core_lower.contains("error decoding response body")
        || core_lower.contains("transport error")
        || core_lower.contains("network error")
        || core_lower.contains("http2:")
        || core_lower.contains("goaway")
    {
        return Some(("Connection interrupted", "Connection dropped", VPN_GUIDANCE));
    }
    if core_lower.contains("dial tcp") {
        return Some(("Couldn\u{2019}t reach the agent service", "Connection failed", VPN_GUIDANCE));
    }
    None
}

fn classify_friendly_stopped(lower: &str) -> (AgentErrorKind, String, Option<String>) {
    if is_region_error(lower) || lower.contains("network region") {
        return (AgentErrorKind::Region, "Unavailable in this region".to_owned(), Some("Region blocked".to_owned()));
    }
    if is_auth_error(lower) || lower.contains("sign in again") || lower.contains("authenticate") {
        return (AgentErrorKind::Auth, "Sign-in required".to_owned(), Some("Unauthenticated".to_owned()));
    }
    if is_context_limit_error(lower) || lower.contains("context limit") {
        return (AgentErrorKind::ContextLimit, "Context limit reached".to_owned(), Some("Too long".to_owned()));
    }
    if is_rate_limit_error(lower) || lower.contains("temporarily busy") {
        return (AgentErrorKind::RateLimit, "Agent service is busy".to_owned(), Some("Rate limited".to_owned()));
    }
    if let Some((title, badge, _)) = classify_network_error(lower, lower) {
        return (AgentErrorKind::Network, title.to_owned(), Some(badge.to_owned()));
    }
    if lower.contains("couldn\u{2019}t reach")
        || lower.contains("could not reach")
        || lower.contains("vpn or network")
        || lower.contains("proxy, or vpn")
    {
        return (
            AgentErrorKind::Network,
            "Couldn\u{2019}t reach the agent service".to_owned(),
            Some("Connection failed".to_owned()),
        );
    }
    if lower.contains("model catalog") || lower.contains("selected model") || lower.contains("available models") {
        return (AgentErrorKind::Model, "Model unavailable".to_owned(), Some("Model error".to_owned()));
    }
    if lower.starts_with("interrupted:") {
        return (AgentErrorKind::Other, "Turn interrupted".to_owned(), None);
    }
    (AgentErrorKind::Other, "Turn stopped".to_owned(), None)
}

fn strip_redundant_leading_title(visible: &str, title: &str) -> String {
    let trimmed = visible.trim();
    if let Some(rest) = trimmed.strip_prefix("Interrupted:") {
        return ensure_sentence(rest.trim());
    }
    // Avoid repeating e.g. "Turn stopped" when the full sentence is already descriptive.
    if trimmed.eq_ignore_ascii_case(title) {
        return String::new();
    }
    trimmed.to_owned()
}

fn split_trailing_retry_note(text: &str) -> (&str, Option<&str>) {
    let trimmed = text.trim();
    for marker in ["Icebow retries in ", "It stopped again after "] {
        if let Some(at) = trimmed.rfind(marker) {
            let base = trimmed[..at].trim_end();
            let note = trimmed[at..].trim();
            if !base.is_empty() && !note.is_empty() {
                return (base, Some(note));
            }
        }
    }
    (trimmed, None)
}

fn split_trailing_technical_detail(text: &str) -> (&str, Option<&str>) {
    let trimmed = text.trim();
    if !trimmed.ends_with(')') {
        return (trimmed, None);
    }
    let Some(open) = trimmed.rfind(" (") else {
        return (trimmed, None);
    };
    let inner = trimmed[open + 2..trimmed.len() - 1].trim();
    let inner_lower = inner.to_ascii_lowercase();
    let looks_technical = inner_lower.starts_with("failed to construct executor:")
        || inner_lower.starts_with("agent executor error:")
        || inner_lower.contains("post \"http")
        || inner_lower.contains("get \"http")
        || inner_lower.contains("dial tcp")
        || inner_lower.contains("unknown model key ");
    if !looks_technical {
        return (trimmed, None);
    }
    (trimmed[..open].trim_end(), Some(inner))
}

fn strip_executor_prefixes(mut text: &str) -> &str {
    const PREFIXES: [&str; 6] = [
        "agent executor error:",
        "failed to construct executor:",
        "generating and executing:",
        "request failed:",
        "the agent could not go on:",
        "internal error:",
    ];
    loop {
        let trimmed = text.trim();
        let lower = trimmed.to_ascii_lowercase();
        let mut matched = false;
        for prefix in PREFIXES {
            if lower.starts_with(prefix) {
                text = &trimmed[prefix.len()..];
                matched = true;
                break;
            }
        }
        if !matched {
            return trimmed;
        }
    }
}

/// Parses Go `net/http` errors like `Post "https://host/path": Service Unavailable` into
/// `(Some("host"), "Service Unavailable")`.
fn extract_http_request_error(text: &str) -> Option<(Option<String>, &str)> {
    const VERBS: [&str; 7] = ["Post ", "Get ", "Put ", "Delete ", "Patch ", "Head ", "Do "];
    let trimmed = text.trim();
    for verb in VERBS {
        if let Some(after_verb) = trimmed.strip_prefix(verb)
            && let Some(after_quote) = after_verb.strip_prefix('"')
            && (after_quote.starts_with("https://") || after_quote.starts_with("http://"))
            && let Some(end_quote) = after_quote.find('"')
        {
            let url = &after_quote[..end_quote];
            let rest = after_quote[end_quote + 1..].trim_start();
            let reason = rest.strip_prefix(':').unwrap_or(rest).trim();
            if !reason.is_empty() {
                return Some((host_of_url(url), reason));
            }
        }
    }
    None
}

fn extract_url_host(text: &str) -> Option<String> {
    let idx = text.find("https://").or_else(|| text.find("http://"))?;
    let tail = &text[idx..];
    let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>' | ',')).unwrap_or(tail.len());
    host_of_url(&tail[..end])
}

fn host_of_url(url: &str) -> Option<String> {
    let after_scheme = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split('@').next_back().unwrap_or("");
    let host = if let Some(bracketed) = host.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    (!host.is_empty()).then(|| host.to_owned())
}

fn strip_inline_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("https://").or_else(|| rest.find("http://")) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx..];
        let end = after.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>')).unwrap_or(after.len());
        if let Some(host) = host_of_url(&after[..end]) {
            out.push_str(&host);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// `text` as a sentence, from its capital to its full stop.
pub fn ensure_sentence(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let mut chars = text.chars();
    let first = chars.next().unwrap();
    let mut out = first.to_uppercase().collect::<String>();
    out.push_str(chars.as_str());
    if !out.ends_with(['.', '!', '?', '\u{2026}']) {
        out.push('.');
    }
    out
}

fn is_region_error(lower: &str) -> bool {
    lower.contains("location is not supported")
        || lower.contains("not available in your country")
        || lower.contains("not available in your region")
        || lower.contains("unsupported region")
        || lower.contains("unsupported country")
        || lower.contains("country or region")
        || lower.contains("ineligible")
}

fn is_auth_error(lower: &str) -> bool {
    lower.contains("not logged in")
        || lower.contains("unauthenticated")
        || lower.contains("code 401")
        || lower.contains("401 unauthorized")
        || lower.contains("invalid_grant")
        || lower.contains("authentication required")
}

/// Whether `text` describes exhausted usage/model quota (which will not recover on immediate
/// retry and should pause or fail over instead of wasting automatic retry turns).
pub fn is_quota_exhausted_text(text: &str) -> bool {
    is_quota_exhausted_error(&text.to_ascii_lowercase())
}

/// The longest wait an error can name and still be a passing limit, worth retrying by itself.
const PASSING_WAIT_MS: u64 = 5 * 60 * 1000;

fn is_quota_exhausted_error(lower: &str) -> bool {
    names_spent_quota(lower)
        && !lower.contains("per minute")
        && !lower.contains("per second")
        && named_wait_ms(lower).is_none_or(|wait| wait > PASSING_WAIT_MS)
}

/// Whether the words are ones used for an account's quota, whether it is spent for hours or only
/// for this minute. The service itself being at capacity is not among them.
fn names_spent_quota(lower: &str) -> bool {
    const WORDS: [&str; 18] = [
        "quota exceeded",
        "exceeded your current quota",
        "quota exhausted",
        "quota reached",
        "quota will reset",
        "out of quota",
        "usage quota",
        "exhausted your capacity",
        "usage limit",
        "out of usage",
        "out of extra usage",
        "out of credits",
        "credit balance is too low",
        "daily limit",
        "weekly limit",
        "5-hour limit",
        "your session limit",
        "exceeded your quota",
    ];
    WORDS.iter().any(|words| lower.contains(words))
}

/// How long an error says to wait, in milliseconds, as in "Your quota will reset after 4h20m",
/// "Please retry in 12.5s" or "Try again in 3 minutes".
pub fn named_wait_ms(text: &str) -> Option<u64> {
    const LEADS: [&str; 8] = [
        "reset after ",
        "resets after ",
        "reset in ",
        "resets in ",
        "retry in ",
        "retry after ",
        "try again in ",
        "try again after ",
    ];
    let lower = text.to_ascii_lowercase();
    LEADS.iter().find_map(|lead| lower.split(lead).skip(1).find_map(leading_duration_ms))
}

fn leading_duration_ms(text: &str) -> Option<u64> {
    let mut rest = text.trim_start();
    let mut total = None;
    loop {
        let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let Ok(amount) = rest[..digits].parse::<f64>() else { break };
        let after = rest[digits..].trim_start();
        let letters = after.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(after.len());
        let unit = match &after[..letters] {
            "ms" | "millisecond" | "milliseconds" => 1.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1_000.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60_000.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600_000.0,
            "d" | "day" | "days" => 86_400_000.0,
            _ => break,
        };
        total = Some(total.unwrap_or(0_u64).saturating_add((amount * unit) as u64));
        rest = after[letters..].trim_start_matches([' ', ',']);
    }
    total
}

fn contains_http_status(lower: &str, code: &str) -> bool {
    let bytes = lower.as_bytes();
    let code_len = code.len();
    let mut start = 0;
    while let Some(rel) = lower[start..].find(code) {
        let pos = start + rel;
        let end = pos + code_len;
        let prev_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let next_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if prev_ok && next_ok {
            let before = lower[..pos].trim_end();
            let after = lower[end..].trim_start();
            let prefix_http = before.is_empty()
                || before.ends_with("http")
                || before.ends_with("http/")
                || before.ends_with("status")
                || before.ends_with("status:")
                || before.ends_with("status=")
                || before.ends_with("code")
                || before.ends_with("code:")
                || before.ends_with("code=")
                || before.ends_with("error")
                || before.ends_with("error:")
                || before.ends_with("response")
                || before.ends_with("returned")
                || before.ends_with('(')
                || before.ends_with('[');
            let suffix_http = after.starts_with("too many requests")
                || after.starts_with("rate limit")
                || after.starts_with("resource_exhausted")
                || after.starts_with("bad gateway")
                || after.starts_with("service unavailable")
                || after.starts_with("gateway timeout")
                || after.starts_with("overloaded")
                || (before.is_empty() && (after.is_empty() || after.starts_with(':')));
            // Explicitly reject non-HTTP numeric contexts like "line 502" or "port 503".
            let non_http_prefix = before.ends_with("line")
                || before.ends_with("line:")
                || before.ends_with("col")
                || before.ends_with("column")
                || before.ends_with("port")
                || before.ends_with("pid")
                || before.ends_with("exit")
                || before.ends_with("byte")
                || before.ends_with("bytes")
                || before.ends_with("step")
                || before.ends_with('#');
            if !non_http_prefix && (prefix_http || suffix_http) {
                return true;
            }
        }
        start = end;
    }
    false
}

fn is_rate_limit_error(lower: &str) -> bool {
    contains_http_status(lower, "429")
        || lower.contains("too many requests")
        || lower.contains("resource_exhausted")
        || lower.contains("rate limit")
        || lower.contains("overloaded")
        || lower.contains("capacity exhausted")
        || names_spent_quota(lower)
}

fn is_context_limit_error(lower: &str) -> bool {
    lower.contains("prompt is too long")
        || lower.contains("context length")
        || lower.contains("context window")
        || lower.contains("maximum context")
        || lower.contains("too many tokens")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_antigravity_vpn_down_service_unavailable_without_leaking_url() {
        let raw = "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable";
        let err = parse_executor_error(raw).expect("executor error should parse");
        assert_eq!(err.kind, AgentErrorKind::Network);
        assert_eq!(err.title, "Couldn\u{2019}t reach the agent service");
        assert_eq!(err.badge.as_deref(), Some("Service Unavailable"));
        assert_eq!(err.host.as_deref(), Some("daily-cloudcode-pa.googleapis.com"));
        assert!(err.guidance.contains("VPN"), "got: {}", err.guidance);
        assert!(err.retryable);
        assert!(!err.summary.contains("https://"), "summary must not leak raw URL: {}", err.summary);
        assert!(!err.summary.contains('\u{26a0}'), "summary must not include raw warning glyph: {}", err.summary);
        assert!(err.detail.as_deref().is_some_and(|d| d.starts_with("agent executor error:")));

        let named = err.summary_for(Some("agy"));
        assert_eq!(
            named,
            "Couldn\u{2019}t reach agy (Service Unavailable). Check your VPN or network connection, then try again."
        );
    }

    #[test]
    fn classifies_dns_timeout_proxy_tls_reset_region_auth_and_rate_limit_errors() {
        let cases = [
            (
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1\": dial tcp: lookup daily-cloudcode-pa.googleapis.com: no such host",
                AgentErrorKind::Network,
                Some("DNS failed"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1\": dial tcp 142.250.0.1:443: i/o timeout",
                AgentErrorKind::Network,
                Some("Timed out"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://api.example.com/v1\": proxyconnect tcp: dial tcp 127.0.0.1:7890: connection refused",
                AgentErrorKind::Network,
                Some("Proxy error"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://api.example.com/v1\": remote error: tls: handshake failure",
                AgentErrorKind::Network,
                Some("TLS error"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://api.example.com/v1\": unexpected EOF",
                AgentErrorKind::Network,
                Some("Connection dropped"),
                true,
            ),
            (
                "\u{26a0} agent executor error: PERMISSION_DENIED (code 403): User location is not supported for the API use.",
                AgentErrorKind::Region,
                Some("Region blocked"),
                false,
            ),
            (
                "\u{26a0} FAILED_PRECONDITION (code 400): User location is not supported for the API use.",
                AgentErrorKind::Region,
                Some("Region blocked"),
                false,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: code 401: Unauthenticated",
                AgentErrorKind::Auth,
                Some("Unauthenticated"),
                false,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: RESOURCE_EXHAUSTED (429): Too Many Requests",
                AgentErrorKind::RateLimit,
                Some("Rate limited"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: RESOURCE_EXHAUSTED (429): You have exhausted your capacity on this model. Your quota will reset after 4h20m.",
                AgentErrorKind::RateLimit,
                Some("Quota reached"),
                false,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: model quota exceeded for claude-opus-4-6",
                AgentErrorKind::RateLimit,
                Some("Quota reached"),
                false,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: RESOURCE_EXHAUSTED (429): You exceeded your current quota. Please retry in 12.5s.",
                AgentErrorKind::RateLimit,
                Some("Rate limited"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: Quota exceeded for requests per minute",
                AgentErrorKind::RateLimit,
                Some("Rate limited"),
                true,
            ),
            (
                "\u{26a0} agent executor error: generating and executing: model capacity exhausted",
                AgentErrorKind::RateLimit,
                Some("Overloaded"),
                true,
            ),
            (
                "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found",
                AgentErrorKind::Model,
                Some("Model error"),
                false,
            ),
        ];

        for (raw, expected_kind, expected_badge, expected_retryable) in cases {
            let err = parse_executor_error(raw).unwrap_or_else(|| panic!("expected parse for: {raw}"));
            assert_eq!(err.kind, expected_kind, "raw={raw}");
            assert_eq!(err.badge.as_deref(), expected_badge, "raw={raw}");
            assert_eq!(err.retryable, expected_retryable, "raw={raw}");
            assert!(!err.summary.contains("https://"), "summary leaked URL for {raw}: {}", err.summary);
        }
    }

    #[test]
    fn reads_how_long_an_error_says_to_wait() {
        assert_eq!(named_wait_ms("Your quota will reset after 4h20m."), Some(15_600_000));
        assert_eq!(named_wait_ms("Please retry in 12.5s."), Some(12_500));
        assert_eq!(named_wait_ms("Try again in 3 minutes, 5 seconds"), Some(185_000));
        assert_eq!(named_wait_ms("Quota resets in a while"), None);
        assert!(!is_quota_exhausted_text("The 5-hour build timed out"));
    }

    #[test]
    fn ignores_ordinary_assistant_prose_discussing_executor_errors() {
        assert!(parse_executor_error("Fixed the bug in `agent executor error:` handling.").is_none());
        assert!(parse_executor_error("The error `⚠ agent executor error: ...` happens when VPN drops.").is_none());
        assert!(
            parse_executor_error("\u{26a0} agent executor error: foo\n\nHere is why this happened in detail.")
                .is_none()
        );
        assert!(parse_executor_error("\u{26a0} Watch out for stale caches.").is_none());
        assert!(parse_executor_error("\u{26a0} FAILED_PRECONDITION (code 400) is what the API answers.").is_none());
        assert!(parse_executor_error("\u{26a0} NOTE (code path): the cache is stale.").is_none());

        assert!(split_executor_error("Fixed the bug in `agent executor error:` handling.").is_none());
        assert!(
            split_executor_error("The error `\u{26a0} agent executor error: foo` happens when VPN drops.").is_none()
        );
        assert!(split_executor_error("When VPN drops, agy prints \"\u{26a0} agent executor error: foo\"").is_none());
        assert!(split_executor_error("```text\n\u{26a0} agent executor error: foo\n```").is_none());
        assert!(
            split_executor_error("\u{26a0} agent executor error: foo\n\nHere is why this happened in detail.")
                .is_none()
        );
    }

    #[test]
    fn splits_trailing_executor_error_appended_after_assistant_prose() {
        let raw = "Fixed the `Option<Result<_, _>>` match in rex.rs and restarted the Icebow test run. \
                   Waiting for completion. \u{26a0} agent executor error: generating and executing: \
                   request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable";
        let (prefix, err) = split_executor_error(raw).expect("trailing executor error should split");
        assert_eq!(
            prefix,
            "Fixed the `Option<Result<_, _>>` match in rex.rs and restarted the Icebow test run. Waiting for completion."
        );
        assert_eq!(err.kind, AgentErrorKind::Network);
        assert_eq!(err.badge.as_deref(), Some("Service Unavailable"));
        assert!(err.retryable);

        let standalone =
            "\u{26a0} agent executor error: generating and executing: RESOURCE_EXHAUSTED (429): Too Many Requests";
        let (empty_prefix, rate_err) =
            split_executor_error(standalone).expect("standalone executor error should split");
        assert!(empty_prefix.is_empty());
        assert_eq!(rate_err.kind, AgentErrorKind::RateLimit);
    }

    #[test]
    fn bare_numbers_like_line_502_or_session_429_are_not_misclassified_as_http_errors() {
        let line_err = parse_stopped_error("Build failed at line 502 of src/main.rs").unwrap();
        assert_eq!(line_err.kind, AgentErrorKind::Other);
        assert_eq!(line_err.badge, None);

        let sid_err = parse_stopped_error("Could not find session w-429abc").unwrap();
        assert_eq!(sid_err.kind, AgentErrorKind::Other);

        let port_err = parse_stopped_error("Listener failed on port 5030").unwrap();
        assert_eq!(port_err.kind, AgentErrorKind::Other);

        let http_502 = parse_stopped_error("Upstream returned HTTP 502").unwrap();
        assert_eq!(http_502.kind, AgentErrorKind::Network);
        assert_eq!(http_502.badge.as_deref(), Some("Bad Gateway"));

        let http_429 = parse_stopped_error("API error: status 429").unwrap();
        assert_eq!(http_429.kind, AgentErrorKind::RateLimit);

        let http_504 = parse_stopped_error("Request failed (504)").unwrap();
        assert_eq!(http_504.kind, AgentErrorKind::Network);
        assert_eq!(http_504.badge.as_deref(), Some("Gateway Timeout"));
    }

    #[test]
    fn parse_stopped_error_skips_user_stop_and_splits_trailing_technical_detail() {
        assert!(parse_stopped_error("Stopped by you.").is_none());
        assert!(parse_stopped_error("   ").is_none());

        let region = parse_stopped_error(
            "agy is unavailable in your current network region (User location is not supported). \
             Check your VPN or proxy region and try again. (failed to construct executor: plan model not specified)",
        )
        .expect("region failure should parse");
        assert_eq!(region.kind, AgentErrorKind::Region);
        assert_eq!(region.badge.as_deref(), Some("Region blocked"));
        assert!(!region.guidance.contains("failed to construct executor"));
        assert_eq!(region.detail.as_deref(), Some("failed to construct executor: plan model not specified"));

        let transport = parse_stopped_error(
            "The agent could not go on: Post \"https://daily-cloudcode-pa.googleapis.com/v1\": Service Unavailable",
        )
        .expect("raw transport error should parse");
        assert_eq!(transport.kind, AgentErrorKind::Network);
        assert_eq!(transport.badge.as_deref(), Some("Service Unavailable"));
        assert_eq!(transport.host.as_deref(), Some("daily-cloudcode-pa.googleapis.com"));
        assert!(!transport.guidance.contains("https://"));

        let friendly = parse_stopped_error(
            "Couldn\u{2019}t reach agy (Service Unavailable). Check your VPN or network connection, then try again. Icebow retries in a moment (1 of 2).",
        )
        .expect("friendly network error should parse");
        assert_eq!(friendly.kind, AgentErrorKind::Network);
        assert_eq!(friendly.title, "Couldn\u{2019}t reach agy");
        assert_eq!(friendly.badge.as_deref(), Some("Service Unavailable"));
        assert_eq!(
            friendly.guidance,
            "Check your VPN or network connection, then try again. Icebow retries in a moment (1 of 2)."
        );

        let stream_drop = parse_stopped_error(
            "The agent could not go on: stream disconnected before completion: Transport error: network error: error decoding response body. Icebow retries in a moment (2 of 2).",
        )
        .expect("stream disconnect error should parse");
        assert_eq!(stream_drop.kind, AgentErrorKind::Network);
        assert_eq!(stream_drop.title, "Connection interrupted");
        assert_eq!(stream_drop.badge.as_deref(), Some("Connection dropped"));
        assert!(stream_drop.retryable);
        assert_eq!(
            stream_drop.guidance,
            "Check your VPN or network connection, then try again. Icebow retries in a moment (2 of 2)."
        );
        assert_eq!(
            stream_drop.detail.as_deref(),
            Some(
                "The agent could not go on: stream disconnected before completion: Transport error: network error: error decoding response body."
            )
        );
    }
}
