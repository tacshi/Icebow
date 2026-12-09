use serde::{Deserialize, Serialize};

/// Maximum serialized byte size of a preview reply payload, leaving headroom under [`crate::MAX_FRAME`].
pub const MAX_PREVIEW_RESULT: usize = 128 * 1024;

/// How the UI should respond when an agent opens a live dev preview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewFocus {
    /// Open or focus the Right Stage Preview automatically.
    #[default]
    Auto,
    /// Load/update without forcing the Right Stage open if it was closed.
    Passive,
}

/// Interactive action an agent can perform inside a loopback live dev preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewActKind {
    Click,
    Fill,
    Select,
    Scroll,
    Press,
    Reload,
    Eval,
}

/// Command sent from `altond` to a connected Alton UI client hosting the Right Stage Preview WebView.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PreviewCommand {
    /// Opens a loopback dev server URL in Right Stage Preview and waits for initial load.
    Open {
        url: String,
        #[serde(default)]
        focus: PreviewFocus,
    },
    /// Returns a compact DOM/accessibility snapshot, or deep details for a single selector/`@eN` ref.
    Inspect {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_depth: Option<u8>,
        #[serde(default)]
        include_styles: bool,
    },
    /// Returns buffered console logs, uncaught errors, and failed `fetch`/`XHR` requests.
    Console {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<String>,
        #[serde(default)]
        clear: bool,
    },
    /// Performs an interactive DOM action or evaluates a targeted script on the loopback page.
    Act {
        kind: PreviewActKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script: Option<String>,
    },
}

/// Parses an unprivileged loopback HTTP URL (`localhost`, `127.0.0.1`, `[::1]`, or `0.0.0.0` on
/// port `1024..=65535`) into `(port, path_query_fragment)`.
///
/// Rejects userinfo (`@`), non-HTTP schemes, control characters, and ports below 1024.
pub fn parse_loopback_http_url(url: &str) -> Option<(u16, String)> {
    let trimmed = url.trim();
    if trimmed.len() < 7 || !trimmed[..7].eq_ignore_ascii_case("http://") {
        return None;
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let after = &trimmed[7..];
    let (authority, rest) = match after.find(['/', '?', '#']) {
        Some(at) => (&after[..at], &after[at..]),
        None => (after, ""),
    };
    if authority.contains('@') {
        return None;
    }
    let port_str = strip_loopback_host(authority)?;
    let port: u16 = port_str.parse().ok()?;
    (port >= 1024).then(|| (port, rest.to_owned()))
}

/// Normalizes a valid loopback HTTP URL to `http://localhost:<port><path_query_fragment>`.
pub fn normalize_loopback_url(url: &str) -> Option<String> {
    let (port, rest) = parse_loopback_http_url(url)?;
    Some(format!("http://localhost:{port}{rest}"))
}

/// Returns `true` when `url` is a valid unprivileged loopback HTTP URL (`port >= 1024`).
pub fn is_loopback_preview_url(url: &str) -> bool {
    parse_loopback_http_url(url).is_some()
}

fn strip_loopback_host(authority: &str) -> Option<&str> {
    const PREFIXES: &[&str] = &["localhost:", "127.0.0.1:", "[::1]:", "0.0.0.0:"];
    for prefix in PREFIXES {
        if authority.len() >= prefix.len() && authority[..prefix.len()].eq_ignore_ascii_case(prefix) {
            return Some(&authority[prefix.len()..]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_loopback_urls() {
        assert_eq!(parse_loopback_http_url("http://localhost:5173/app?a=1#top"), Some((5173, "/app?a=1#top".into())));
        assert_eq!(parse_loopback_http_url("http://127.0.0.1:3000"), Some((3000, String::new())));
        assert_eq!(parse_loopback_http_url("http://[::1]:8080/api"), Some((8080, "/api".into())));
        assert_eq!(parse_loopback_http_url("http://0.0.0.0:4321/"), Some((4321, "/".into())));
        assert_eq!(normalize_loopback_url("http://127.0.0.1:3000/dash"), Some("http://localhost:3000/dash".into()));
    }

    #[test]
    fn rejects_non_loopback_privileged_and_malformed_urls() {
        assert_eq!(parse_loopback_http_url("https://localhost:3000"), None);
        assert_eq!(parse_loopback_http_url("http://example.com:3000"), None);
        assert_eq!(parse_loopback_http_url("http://localhost:80"), None);
        assert_eq!(parse_loopback_http_url("http://localhost:1023"), None);
        assert_eq!(parse_loopback_http_url("http://localhost:3000@evil.com/"), None);
        assert_eq!(parse_loopback_http_url("http://user@localhost:3000/"), None);
        assert_eq!(parse_loopback_http_url("javascript:alert(1)"), None);
        assert_eq!(parse_loopback_http_url("http://localhost:3000/\nfoo"), None);
    }

    #[test]
    fn preview_command_round_trips_over_json() {
        let cmd = PreviewCommand::Act {
            kind: PreviewActKind::Fill,
            target: Some("@e3".into()),
            value: Some("hello".into()),
            script: None,
        };
        let wire = serde_json::to_value(&cmd).unwrap();
        assert_eq!(serde_json::from_value::<PreviewCommand>(wire).unwrap(), cmd);
    }
}
