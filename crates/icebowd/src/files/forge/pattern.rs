//! Synchronous URL and git remote pattern matching for plugin-declared code hosts.
//!
//! Patterns are compiled and validated when a plugin manifest is loaded and matched directly in
//! `icebowd` without starting the plugin subprocess.
//!
//! Supported placeholders:
//! - `{repo}` — two path segments (`owner/repo`).
//! - `{repo:N}` — `N` path segments (`2..=8`), joined with `/`.
//! - `{repo:N:LIT}` — `N` path segments with literal segment `LIT` right before the last segment
//!   (for example `{repo:3:_git}` matches `org/project/_git/repo` and yields `org/project/repo`).
//! - `{number}` — positive decimal item number (in `urls.pull` / `urls.issue`).

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
struct RepoPlaceholder {
    segments: usize,
    infix_before_last: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathToken {
    Literal(String),
    Repo(RepoPlaceholder),
    Number,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RemoteTransport {
    Http { scheme: String, host: String },
    Ssh { user: Option<String>, host: String },
}

/// Compiled git remote pattern (HTTPS or SSH/SCP) that extracts a normalized repository slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemotePattern {
    transport: RemoteTransport,
    tokens: Vec<PathToken>,
}

/// Compiled web item URL pattern (`urls.pull` or `urls.issue`) that extracts `(repo, number)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemUrlPattern {
    scheme: String,
    host: String,
    tokens: Vec<PathToken>,
}

impl RemotePattern {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('?') || trimmed.contains('#') {
            bail!("Invalid remote pattern `{raw}`.");
        }
        let (transport, path_str) = if let Some(rest) = trimmed.strip_prefix("https://") {
            let (host, path) = split_authority_and_path(rest, raw)?;
            (RemoteTransport::Http { scheme: "https".to_owned(), host }, path)
        } else if let Some(rest) = trimmed.strip_prefix("http://") {
            let (host, path) = split_authority_and_path(rest, raw)?;
            (RemoteTransport::Http { scheme: "http".to_owned(), host }, path)
        } else if let Some(rest) = trimmed.strip_prefix("ssh://") {
            let (authority, path) =
                rest.split_once('/').with_context(|| format!("Invalid SSH remote pattern `{raw}`."))?;
            let (user, host) = split_ssh_authority(authority, raw)?;
            (RemoteTransport::Ssh { user, host }, path)
        } else if let Some((authority, path)) = trimmed.split_once(':').filter(|(left, _)| !left.contains('/')) {
            let (user, host) = split_ssh_authority(authority, raw)?;
            (RemoteTransport::Ssh { user, host }, path)
        } else {
            bail!("Remote pattern `{raw}` must start with `https://`, `ssh://`, or `<user>@<host>:`.");
        };

        let tokens = parse_path_tokens(path_str, false, raw)?;
        let repo_count = tokens.iter().filter(|t| matches!(t, PathToken::Repo(_))).count();
        if repo_count != 1 {
            bail!("Remote pattern `{raw}` must contain exactly one `{{repo...}}` placeholder.");
        }
        Ok(Self { transport, tokens })
    }

    pub(crate) fn matches(&self, url: &str) -> Option<String> {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.contains('?') || trimmed.contains('#') {
            return None;
        }
        let path = match &self.transport {
            RemoteTransport::Http { scheme, host } => {
                let prefix = format!("{scheme}://");
                let rest = strip_ascii_prefix(trimmed, &prefix)?;
                let (authority, path) = rest.split_once('/')?;
                // HTTPS clone URLs (notably Azure DevOps `https://org@dev.azure.com/...`) often carry userinfo.
                let host_part = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
                if !host_part.eq_ignore_ascii_case(host) {
                    return None;
                }
                path
            }
            RemoteTransport::Ssh { user, host } => {
                let (in_user, in_host, path) = if let Some(rest) = strip_ascii_prefix(trimmed, "ssh://") {
                    let (authority, path) = rest.split_once('/')?;
                    let (u, host_port) = match authority.rsplit_once('@') {
                        Some((u, h)) => (Some(u), h),
                        None => (None, authority),
                    };
                    let h = host_port.split(':').next().unwrap_or(host_port);
                    (u, h, path)
                } else {
                    let (authority, path) = trimmed.split_once(':').filter(|(left, _)| !left.contains('/'))?;
                    let (u, h) = match authority.rsplit_once('@') {
                        Some((u, h)) => (Some(u), h),
                        None => (None, authority),
                    };
                    (u, h, path)
                };
                if !in_host.eq_ignore_ascii_case(host) {
                    return None;
                }
                if let Some(expected_user) = user
                    && !in_user.is_some_and(|u| u == expected_user)
                {
                    return None;
                }
                path
            }
        };

        let clean = path.trim_matches('/');
        let clean = clean.strip_suffix(".git").unwrap_or(clean);
        let segs: Vec<&str> = clean.split('/').collect();
        let (repo, _) = match_path_tokens(&self.tokens, &segs, false)?;
        Some(repo)
    }
}

impl ItemUrlPattern {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('?') || trimmed.contains('#') {
            bail!("Invalid item URL pattern `{raw}`.");
        }
        let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
            ("https".to_owned(), r)
        } else if let Some(r) = trimmed.strip_prefix("http://") {
            ("http".to_owned(), r)
        } else {
            bail!("Item URL pattern `{raw}` must use `https://`.");
        };
        let (host, path) = split_authority_and_path(rest, raw)?;
        if scheme == "http" && !is_loopback_host(&host) {
            bail!("Item URL pattern `{raw}` must use `https://` (only loopback hosts may use `http://`).");
        }
        let tokens = parse_path_tokens(path, true, raw)?;
        let repo_count = tokens.iter().filter(|t| matches!(t, PathToken::Repo(_))).count();
        let num_count = tokens.iter().filter(|t| matches!(t, PathToken::Number)).count();
        if repo_count != 1 || num_count != 1 {
            bail!("Item URL pattern `{raw}` must contain exactly one `{{repo...}}` and one `{{number}}` placeholder.");
        }
        Ok(Self { scheme, host, tokens })
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    pub(crate) fn matches(&self, url: &str) -> Option<(String, u64)> {
        let trimmed = url.trim();
        let no_qf = trimmed.split(['?', '#']).next()?;
        let prefix = format!("{}://", self.scheme);
        let rest = strip_ascii_prefix(no_qf, &prefix)?;
        let (authority, path) = rest.split_once('/')?;
        if authority.contains('@') || !authority.eq_ignore_ascii_case(&self.host) {
            return None;
        }
        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
        let allow_trailing = matches!(self.tokens.last(), Some(PathToken::Number));
        let (repo, number) = match_path_tokens(&self.tokens, &segs, allow_trailing)?;
        Some((repo, number?))
    }
}

/// Whether `url` is a valid HTTP(S) URL whose host matches `declared_host` (with no embedded
/// userinfo). Only loopback hosts may use plain `http://`.
pub(crate) fn url_on_host(url: &str, declared_host: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else { return false };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(url_host) = parsed.host_str() else { return false };
    let expected = declared_host.trim().to_ascii_lowercase();
    if expected.is_empty() {
        return false;
    }
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback_host(&expected) => {}
        _ => return false,
    }
    let actual = match parsed.port() {
        Some(port) => format!("{}:{port}", url_host.to_ascii_lowercase()),
        None => url_host.to_ascii_lowercase(),
    };
    actual == expected
}

/// Returns `url` if it is on `declared_host`, or an empty string otherwise.
pub(crate) fn sanitize_host_url(url: &str, declared_host: &str) -> String {
    if url_on_host(url, declared_host) { url.trim().to_owned() } else { String::new() }
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host.split(':').next().unwrap_or(host);
    matches!(bare, "127.0.0.1" | "localhost" | "[::1]")
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len()).filter(|start| start.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
}

fn split_authority_and_path<'a>(rest: &'a str, raw: &str) -> Result<(String, &'a str)> {
    let (authority, path) = rest.split_once('/').with_context(|| format!("Pattern `{raw}` is missing a path."))?;
    if authority.is_empty() || authority.contains('@') || authority.contains("..") {
        bail!("Pattern `{raw}` has an invalid host `{authority}`.");
    }
    let host = authority.to_ascii_lowercase();
    if !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':')) {
        bail!("Pattern `{raw}` has an invalid host `{authority}`.");
    }
    Ok((host, path))
}

fn split_ssh_authority(authority: &str, raw: &str) -> Result<(Option<String>, String)> {
    let (user, host_port) = match authority.rsplit_once('@') {
        Some((u, h)) if !u.is_empty() => (Some(u.to_owned()), h),
        Some(_) => bail!("Pattern `{raw}` has an empty SSH username."),
        None => (None, authority),
    };
    let host = host_port.split(':').next().unwrap_or(host_port).to_ascii_lowercase();
    if host.is_empty()
        || host.contains("..")
        || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        bail!("Pattern `{raw}` has an invalid SSH host `{host_port}`.");
    }
    Ok((user, host))
}

fn parse_path_tokens(path: &str, allow_number: bool, raw: &str) -> Result<Vec<PathToken>> {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        bail!("Pattern `{raw}` has an empty path.");
    }
    let mut tokens = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            bail!("Pattern `{raw}` contains an invalid path segment `{seg}`.");
        }
        if seg == "{number}" {
            if !allow_number {
                bail!("Remote pattern `{raw}` cannot contain `{{number}}`.");
            }
            tokens.push(PathToken::Number);
        } else if seg == "{repo}" {
            tokens.push(PathToken::Repo(RepoPlaceholder { segments: 2, infix_before_last: None }));
        } else if let Some(inner) = seg.strip_prefix("{repo:").and_then(|s| s.strip_suffix('}')) {
            let mut parts = inner.split(':');
            let count_raw = parts.next().unwrap_or_default();
            let count: usize = count_raw.parse().ok().filter(|&n| (2..=8).contains(&n)).with_context(|| {
                format!("Pattern `{raw}` has invalid repo segment count `{count_raw}` (expected 2..=8).")
            })?;
            let infix = match (parts.next(), parts.next()) {
                (None, None) => None,
                (Some(lit), None)
                    if !lit.is_empty()
                        && lit != "."
                        && lit != ".."
                        && !lit.contains('/')
                        && !lit.chars().any(|c| c.is_whitespace() || c.is_control()) =>
                {
                    Some(lit.to_owned())
                }
                _ => bail!("Pattern `{raw}` has an invalid `{{repo:...}}` placeholder `{seg}`."),
            };
            tokens.push(PathToken::Repo(RepoPlaceholder { segments: count, infix_before_last: infix }));
        } else if seg.contains('{') || seg.contains('}') {
            bail!("Pattern `{raw}` contains an unsupported placeholder `{seg}`.");
        } else {
            tokens.push(PathToken::Literal(seg.to_owned()));
        }
    }
    Ok(tokens)
}

fn match_path_tokens(tokens: &[PathToken], segs: &[&str], allow_trailing: bool) -> Option<(String, Option<u64>)> {
    let mut idx = 0usize;
    let mut repo_out: Option<String> = None;
    let mut num_out: Option<u64> = None;
    for tok in tokens {
        match tok {
            PathToken::Literal(lit) => {
                if *segs.get(idx)? != lit.as_str() {
                    return None;
                }
                idx += 1;
            }
            PathToken::Repo(spec) => {
                let mut captured = Vec::with_capacity(spec.segments);
                match &spec.infix_before_last {
                    None => {
                        for _ in 0..spec.segments {
                            captured.push(decode_repo_segment(segs.get(idx)?)?);
                            idx += 1;
                        }
                    }
                    Some(infix) => {
                        for _ in 0..(spec.segments - 1) {
                            captured.push(decode_repo_segment(segs.get(idx)?)?);
                            idx += 1;
                        }
                        if *segs.get(idx)? != infix.as_str() {
                            return None;
                        }
                        idx += 1;
                        captured.push(decode_repo_segment(segs.get(idx)?)?);
                        idx += 1;
                    }
                }
                repo_out = Some(captured.join("/"));
            }
            PathToken::Number => {
                let n: u64 = segs.get(idx)?.parse().ok()?;
                if n == 0 {
                    return None;
                }
                num_out = Some(n);
                idx += 1;
            }
        }
    }
    if !allow_trailing && idx != segs.len() {
        return None;
    }
    Some((repo_out?, num_out))
}

fn decode_repo_segment(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if decoded.is_empty()
        || decoded == "."
        || decoded == ".."
        || decoded.contains('/')
        || decoded.contains('\\')
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azure_devops_three_segment_https_and_second_ssh_host_patterns_match_and_decode() {
        let https = RemotePattern::parse("https://dev.azure.com/{repo:3:_git}").unwrap();
        let ssh = RemotePattern::parse("git@ssh.dev.azure.com:v3/{repo:3}").unwrap();
        let pull = ItemUrlPattern::parse("https://dev.azure.com/{repo:3:_git}/pullrequest/{number}").unwrap();

        assert_eq!(
            https.matches("https://dev.azure.com/acme/My%20Project/_git/web-app.git").as_deref(),
            Some("acme/My Project/web-app")
        );
        assert_eq!(
            https.matches("https://acme@dev.azure.com/acme/proj/_git/web-app").as_deref(),
            Some("acme/proj/web-app")
        );
        assert_eq!(https.matches("https://dev.azure.com/acme/proj/wrong/web-app"), None);
        assert_eq!(https.matches("https://evil.example/acme/proj/_git/web-app"), None);

        assert_eq!(
            ssh.matches("git@ssh.dev.azure.com:v3/acme/My%20Project/web-app.git").as_deref(),
            Some("acme/My Project/web-app")
        );
        assert_eq!(
            ssh.matches("ssh://git@ssh.dev.azure.com:22/v3/acme/proj/web-app").as_deref(),
            Some("acme/proj/web-app")
        );
        assert_eq!(ssh.matches("git@other.example:v3/acme/proj/web-app"), None);

        assert_eq!(
            pull.matches("https://dev.azure.com/acme/My%20Project/_git/web-app/pullrequest/42?_a=files"),
            Some(("acme/My Project/web-app".to_owned(), 42))
        );
        assert_eq!(
            pull.matches("https://dev.azure.com/acme/proj/_git/web-app/pullrequest/42/files#discussion"),
            Some(("acme/proj/web-app".to_owned(), 42))
        );
        assert_eq!(pull.matches("https://dev.azure.com/acme/proj/_git/web-app/pullrequest/0"), None);
        assert_eq!(pull.matches("https://dev.azure.com/acme/%2e%2e/_git/web-app/pullrequest/42"), None);
    }

    #[test]
    fn an_address_that_is_no_plain_text_where_the_scheme_ends_matches_nothing() {
        let pull = ItemUrlPattern::parse("https://dev.azure.com/{repo:3:_git}/pullrequest/{number}").unwrap();
        assert_eq!(pull.matches("http://\u{2026}"), None);
        assert_eq!(pull.matches("https:/\u{e9}dev.azure.com/a/b/_git/c/pullrequest/1"), None);
    }

    #[test]
    fn two_segment_patterns_and_url_host_sanitization_enforce_boundaries() {
        let https = RemotePattern::parse("https://bitbucket.test/{repo}").unwrap();
        let ssh = RemotePattern::parse("git@bitbucket.test:{repo}").unwrap();
        let pull = ItemUrlPattern::parse("https://bitbucket.test/{repo}/pull-requests/{number}").unwrap();

        assert_eq!(https.matches("https://bitbucket.test/acme/web.git").as_deref(), Some("acme/web"));
        assert_eq!(ssh.matches("git@bitbucket.test:acme/web.git").as_deref(), Some("acme/web"));
        assert_eq!(
            pull.matches("https://bitbucket.test/acme/web/pull-requests/19#comment-1"),
            Some(("acme/web".to_owned(), 19))
        );

        assert!(url_on_host("https://dev.azure.com/acme/proj/_git/web/pullrequest/1", "dev.azure.com"));
        assert!(!url_on_host("https://evil.example/acme/proj/_git/web/pullrequest/1", "dev.azure.com"));
        assert!(!url_on_host("https://user@dev.azure.com/acme/proj", "dev.azure.com"));
        assert!(!url_on_host("http://dev.azure.com/acme/proj", "dev.azure.com"));
        assert!(url_on_host("http://127.0.0.1:8080/repo", "127.0.0.1:8080"));
        assert_eq!(sanitize_host_url("https://evil.example/phish", "dev.azure.com"), "");
    }

    #[test]
    fn invalid_patterns_are_rejected_at_compile_time() {
        assert!(RemotePattern::parse("https://dev.azure.com/no-placeholder").is_err());
        assert!(RemotePattern::parse("https://dev.azure.com/{repo:1}").is_err());
        assert!(RemotePattern::parse("https://dev.azure.com/{repo:3}/{number}").is_err());
        assert!(ItemUrlPattern::parse("http://dev.azure.com/{repo:3:_git}/pullrequest/{number}").is_err());
        assert!(ItemUrlPattern::parse("https://dev.azure.com/{repo:3:_git}/pullrequest/42").is_err());
    }
}
