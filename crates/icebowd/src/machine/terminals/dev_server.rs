//! Port and loopback URL detection for Icebow-managed dev servers.

/// Extracts the most recent unprivileged loopback HTTP(S) URL (`port >= 1024`) from plain
/// ANSI-stripped terminal output, returning `(port, normalized_url)`.
///
/// Loopback aliases (`127.0.0.1`, `[::1]`, `0.0.0.0`) are normalized to `localhost` so the returned
/// URL is clean, clickable, and directly recognized by Icebow's cross-computer preview tunnel.
pub(crate) fn detect_loopback_url(text: &str) -> Option<(u16, String)> {
    let mut last: Option<(u16, String)> = None;
    for line in text.lines() {
        if let Some(found) = scan_explicit_urls(line) {
            last = Some(found);
        }
    }
    if last.is_some() {
        return last;
    }
    // Fallback for servers that print a host:port or "port NNNN" without an http:// scheme
    // (e.g., `Serving HTTP on 0.0.0.0 port 8000`, `listening on localhost:3000`).
    for line in text.lines() {
        if let Some(found) = scan_bare_port(line) {
            last = Some(found);
        }
    }
    last
}

pub(crate) fn has_explicit_loopback_url(text: &str, want_port: u16) -> bool {
    text.lines().any(|line| scan_explicit_urls(line).is_some_and(|(port, _)| port == want_port))
}

fn scan_explicit_urls(line: &str) -> Option<(u16, String)> {
    let lower = line.to_ascii_lowercase();
    let mut cursor = 0;
    let mut found: Option<(u16, String)> = None;
    const SCHEME: &str = "http://";
    while cursor < lower.len() {
        let Some(rel) = lower[cursor..].find(SCHEME) else {
            break;
        };
        let start = cursor + rel;
        let after_scheme = start + SCHEME.len();
        let token_end = line[after_scheme..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
            .map_or(line.len(), |i| after_scheme + i);
        let candidate = line[after_scheme..token_end].trim_end_matches(['.', ',', ';', ')', ']', '}', '!', '?']);
        if let Some((port, path)) = parse_loopback_authority_and_path(candidate) {
            let clean_path = if path == "/" { "" } else { path };
            found = Some((port, format!("http://localhost:{port}{clean_path}")));
        }
        cursor = token_end.max(after_scheme);
    }
    found
}

fn parse_loopback_authority_and_path(candidate: &str) -> Option<(u16, &str)> {
    let (authority, path) = match candidate.find(['/', '?', '#']) {
        Some(at) => (&candidate[..at], &candidate[at..]),
        None => (candidate, ""),
    };
    let port_str = strip_loopback_host(authority)?;
    let port: u16 = port_str.parse().ok()?;
    (port >= 1024).then_some((port, path))
}

fn strip_loopback_host(authority: &str) -> Option<&str> {
    const PREFIXES: &[&str] = &["localhost:", "127.0.0.1:", "[::1]:", "0.0.0.0:", "[::]:"];
    for prefix in PREFIXES {
        if authority.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
            return Some(&authority[prefix.len()..]);
        }
    }
    None
}

fn scan_bare_port(line: &str) -> Option<(u16, String)> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("eaddrinuse")
        || lower.contains("in use")
        || lower.contains("address already")
        || lower.contains("failed to bind")
        || lower.contains("cannot bind")
    {
        return None;
    }
    // Direct `localhost:PORT`, `127.0.0.1:PORT`, `0.0.0.0:PORT`, `[::1]:PORT`
    for prefix in ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:"] {
        let mut cursor = 0;
        while let Some(rel) = lower[cursor..].find(prefix) {
            let start = cursor + rel;
            let digits_start = start + prefix.len();
            let boundary_ok = start == 0
                || (!lower.as_bytes()[start - 1].is_ascii_alphanumeric()
                    && !matches!(lower.as_bytes()[start - 1], b'/' | b':' | b'@'));
            if boundary_ok {
                let digits: String = lower[digits_start..].chars().take_while(char::is_ascii_digit).collect();
                if let Ok(port) = digits.parse::<u16>()
                    && port >= 1024
                {
                    return Some((port, format!("http://localhost:{port}")));
                }
            }
            cursor = digits_start;
        }
    }
    // Phrases like "listening on port 3000", "serving http on 0.0.0.0 port 8000", "started on port 4000"
    let mentions_listen = lower.contains("listening")
        || lower.contains("serving")
        || lower.contains("started")
        || lower.contains("running")
        || lower.contains("ready");
    if mentions_listen {
        let mut cursor = 0;
        while let Some(rel) = lower[cursor..].find("port ") {
            let at = cursor + rel;
            let boundary_ok = at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric();
            let after_port = at + 5;
            if boundary_ok {
                let after = lower[after_port..].trim_start();
                let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
                if let Ok(port) = digits.parse::<u16>()
                    && port >= 1024
                {
                    return Some((port, format!("http://localhost:{port}")));
                }
            }
            cursor = after_port;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_vite_next_uvicorn_and_port_bumps() {
        let vite = "\
  VITE v6.1.0  ready in 210 ms
  ➜  Local:   http://localhost:5173/
  ➜  Network: http://192.168.1.42:5173/";
        assert_eq!(detect_loopback_url(vite), Some((5173, "http://localhost:5173".into())));

        let bumped = "\
Port 5173 is in use, trying another one...
  ➜  Local:   http://localhost:5174/";
        assert_eq!(detect_loopback_url(bumped), Some((5174, "http://localhost:5174".into())));

        let uvicorn = "INFO:     Uvicorn running on http://0.0.0.0:8000 (Press CTRL+C to quit)";
        assert_eq!(detect_loopback_url(uvicorn), Some((8000, "http://localhost:8000".into())));

        let ipv6 = "Listening at http://[::1]:3000/app.";
        assert_eq!(detect_loopback_url(ipv6), Some((3000, "http://localhost:3000/app".into())));

        let python_http = "Serving HTTP on 0.0.0.0 port 8080 (http://0.0.0.0:8080/) ...";
        assert_eq!(detect_loopback_url(python_http), Some((8080, "http://localhost:8080".into())));

        let bare_python = "Serving HTTP on :: port 8123 ...";
        assert_eq!(detect_loopback_url(bare_python), Some((8123, "http://localhost:8123".into())));

        let bare_node = "Server listening on port 4000";
        assert_eq!(detect_loopback_url(bare_node), Some((4000, "http://localhost:4000".into())));
    }

    #[test]
    fn ignores_privileged_ports_and_external_hosts() {
        assert_eq!(detect_loopback_url("http://localhost:80/"), None);
        assert_eq!(detect_loopback_url("https://localhost:5173/"), None);
        assert_eq!(detect_loopback_url("http://example.com:3000/"), None);
        assert_eq!(detect_loopback_url("compiled 42 modules in 1200ms"), None);
        assert_eq!(detect_loopback_url("Generated report 2026 — server ready"), None);
        assert_eq!(detect_loopback_url("Error: listen EADDRINUSE: address already in use 127.0.0.1:3000"), None);
        assert_eq!(detect_loopback_url("Visiting http://中文.example.com:3000/docs"), None);
    }
}
