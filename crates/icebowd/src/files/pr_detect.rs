//! Shell command inspection for forge PR/MR creation (`gh pr create`, `glab mr create`,
//! `tea pr create`, and mutating REST API POSTs) used to link newly created pull/merge requests
//! to the active session immediately.

use super::github::extract_github_pull_urls;

/// Whether `command` contains a forge PR/MR-creating invocation (`gh pr create`, `glab mr create`,
/// `tea pr|pulls create`, or an API POST to GitHub `repos/<owner>/<repo>/pulls` / GitLab
/// `projects/<id>/merge_requests`).
pub(crate) fn is_pr_create_command(command: &str) -> bool {
    split_shell_segments(command).into_iter().any(|words| segment_creates_pr(&words))
}

/// Extracts pull/merge request `(repo, number)` pairs created by a shell command step.
/// Returns empty when `command` is not a PR/MR-creating command.
pub(crate) fn extract_created_pull_urls(command: &str, output: &str) -> Vec<(String, u64)> {
    if !is_pr_create_command(command) {
        return Vec::new();
    }
    let mut found = extract_github_pull_urls(output);
    for (repo, number) in extract_non_github_pull_urls(output) {
        if !found.iter().any(|(r, n)| *n == number && r.eq_ignore_ascii_case(&repo)) {
            found.push((repo, number));
        }
    }
    found
}

/// Extracts `(repo, number)` pairs from GitLab (`/-/merge_requests/<n>`), Gitea/Forgejo/Codeberg
/// (`/pulls/<n>`), and Bitbucket (`/pull-requests/<n>`) URLs in command output.
pub(crate) fn extract_non_github_pull_urls(text: &str) -> Vec<(String, u64)> {
    let mut found: Vec<(String, u64)> = Vec::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | '.' | ';' | ':'));
        let Some(rest) = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://")) else {
            continue;
        };
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let Some((host, path)) = rest.split_once('/') else { continue };
        if host.is_empty() || host.eq_ignore_ascii_case("github.com") {
            continue;
        }
        let parsed = if let Some((repo, tail)) = path.split_once("/-/merge_requests/") {
            parse_pull_tail(repo, tail)
        } else if let Some((repo, tail)) = path.split_once("/pull-requests/") {
            parse_pull_tail(repo, tail)
        } else if let Some((repo, tail)) = path.split_once("/pulls/") {
            parse_pull_tail(repo, tail)
        } else {
            None
        };
        if let Some((repo, number)) = parsed
            && !found.iter().any(|(r, n)| *n == number && r.eq_ignore_ascii_case(&repo))
        {
            found.push((repo, number));
        }
    }
    found
}

fn parse_pull_tail(repo: &str, tail: &str) -> Option<(String, u64)> {
    let repo = repo.trim_matches('/');
    let segs: Vec<&str> = repo.split('/').collect();
    if segs.len() < 2 || segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return None;
    }
    let num_str = tail.split('/').next()?;
    let number: u64 = num_str.parse().ok()?;
    (number > 0).then(|| (repo.to_owned(), number))
}

fn split_shell_segments(command: &str) -> Vec<Vec<String>> {
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut chars = command.chars().peekable();

    let flush_word = |words: &mut Vec<String>, current: &mut String| {
        if !current.is_empty() {
            words.push(std::mem::take(current));
        }
    };
    let flush_segment = |segments: &mut Vec<Vec<String>>, words: &mut Vec<String>, current: &mut String| {
        flush_word(words, current);
        if !words.is_empty() {
            segments.push(std::mem::take(words));
        }
    };

    while let Some(c) = chars.next() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                current.push(c);
            }
            continue;
        }
        if in_double {
            match c {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => current.push(c),
            }
            continue;
        }
        match c {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            ';' | '\n' | '\r' => flush_segment(&mut segments, &mut words, &mut current),
            '&' => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
                flush_segment(&mut segments, &mut words, &mut current);
            }
            '|' => {
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                flush_segment(&mut segments, &mut words, &mut current);
            }
            c if c.is_whitespace() => flush_word(&mut words, &mut current),
            _ => current.push(c),
        }
    }
    flush_segment(&mut segments, &mut words, &mut current);
    segments
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else { return false };
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ForgeCli {
    Gh,
    Glab,
    Tea,
}

fn forge_cli_program(word: &str) -> Option<ForgeCli> {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    if base.eq_ignore_ascii_case("gh") || base.eq_ignore_ascii_case("gh.exe") {
        Some(ForgeCli::Gh)
    } else if base.eq_ignore_ascii_case("glab") || base.eq_ignore_ascii_case("glab.exe") {
        Some(ForgeCli::Glab)
    } else if base.eq_ignore_ascii_case("tea") || base.eq_ignore_ascii_case("tea.exe") {
        Some(ForgeCli::Tea)
    } else {
        None
    }
}

fn is_repos_pulls_endpoint(raw: &str) -> bool {
    let path = raw.trim_start_matches('/').split(['?', '#']).next().unwrap_or("");
    let mut parts = path.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("repos"), Some(owner), Some(repo), Some("pulls"), None) if !owner.is_empty() && !repo.is_empty()
    )
}

fn is_gitlab_mrs_endpoint(raw: &str) -> bool {
    let path = raw.trim_start_matches('/').split(['?', '#']).next().unwrap_or("");
    let mut parts = path.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("projects"), Some(project), Some("merge_requests"), None) if !project.is_empty()
    )
}

fn segment_creates_pr(words: &[String]) -> bool {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if is_env_assignment(w) || matches!(w, "env" | "command" | "nohup" | "time") {
            i += 1;
            continue;
        }
        break;
    }
    let Some(prog) = words.get(i) else { return false };
    let Some(cli) = forge_cli_program(prog) else {
        return false;
    };
    let mut args = words[i + 1..].iter().peekable();
    let mut positionals: Vec<&str> = Vec::new();
    let mut has_post_or_field = false;
    let mut explicit_non_post = false;
    while let Some(arg) = args.next() {
        let s = arg.as_str();
        if s == "--" {
            positionals.extend(args.map(String::as_str));
            break;
        }
        if matches!(s, "-X" | "--method") {
            if let Some(method) = args.next() {
                if method.eq_ignore_ascii_case("POST") {
                    has_post_or_field = true;
                } else {
                    explicit_non_post = true;
                }
            }
            continue;
        }
        if let Some(method) = s.strip_prefix("--method=") {
            if method.eq_ignore_ascii_case("POST") {
                has_post_or_field = true;
            } else {
                explicit_non_post = true;
            }
            continue;
        }
        if matches!(s, "-f" | "-F" | "--field" | "--raw-field" | "--input") {
            has_post_or_field = true;
            let _ = args.next();
            continue;
        }
        if s.starts_with("--field=")
            || s.starts_with("--raw-field=")
            || s.starts_with("--input=")
            || (s.len() > 2 && (s.starts_with("-f") || s.starts_with("-F")))
        {
            has_post_or_field = true;
            continue;
        }
        if matches!(s, "-R" | "--repo" | "--hostname" | "-l" | "--login" | "-r") {
            let _ = args.next();
            continue;
        }
        if s.starts_with('-') {
            continue;
        }
        positionals.push(s);
    }
    match (cli, positionals.as_slice()) {
        (ForgeCli::Gh, ["pr", "create", ..]) => true,
        (ForgeCli::Gh, ["api", rest @ ..]) => {
            !explicit_non_post && has_post_or_field && rest.iter().any(|p| is_repos_pulls_endpoint(p))
        }
        (ForgeCli::Glab, ["mr", "create" | "new", ..]) => true,
        (ForgeCli::Glab, ["api", rest @ ..]) => {
            !explicit_non_post && has_post_or_field && rest.iter().any(|p| is_gitlab_mrs_endpoint(p))
        }
        (ForgeCli::Tea, ["pr" | "pulls", "create", ..]) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_create_command_detection_matches_creation_and_ignores_reads_or_quoted_text() {
        assert!(is_pr_create_command("gh pr create --title 'Fix' --body 'Details'"));
        assert!(is_pr_create_command(
            "cd ../Portkey && git push -u origin feat/x && GH_PAGER= gh -R tacshi/Portkey pr create --fill"
        ));
        assert!(is_pr_create_command("/opt/homebrew/bin/gh pr create --draft"));
        assert!(is_pr_create_command(
            "gh api repos/tacshi/Portkey/pulls -X POST -f title='Fix' -f head='feat/x' -f base='main'"
        ));
        assert!(!is_pr_create_command("gh pr view 4"));
        assert!(!is_pr_create_command("gh pr list --state open"));
        assert!(!is_pr_create_command("gh pr merge 4 --squash"));
        assert!(!is_pr_create_command("git commit -m \"gh pr create\""));
        assert!(!is_pr_create_command("gh api repos/tacshi/Portkey/pulls/4/comments -f body='hi'"));
        assert!(!is_pr_create_command("gh api -X GET repos/tacshi/Portkey/pulls"));

        let urls = extract_created_pull_urls(
            "cd ../Portkey && gh pr create --title 'Sign' --body 'Done'",
            "Creating pull request for feat/jdesire-v2-signing into main in tacshi/Portkey\n\nhttps://github.com/tacshi/Portkey/pull/4\n",
        );
        assert_eq!(urls, vec![("tacshi/Portkey".into(), 4)]);
        assert!(
            extract_created_pull_urls("gh pr view 4", "https://github.com/tacshi/Portkey/pull/4").is_empty(),
            "read-only gh pr view must not be treated as PR creation"
        );

        // GitLab (`glab`) and Gitea/Codeberg (`tea`) PR/MR creation + multi-forge URL extraction.
        assert!(is_pr_create_command("glab mr create --fill --yes"));
        assert!(is_pr_create_command("glab -R org/sub/repo mr new --title 'Fix'"));
        assert!(is_pr_create_command("glab api projects/42/merge_requests -X POST -f title=Fix"));
        assert!(!is_pr_create_command("glab mr view 12"));
        assert!(!is_pr_create_command("glab mr merge 12"));
        assert!(is_pr_create_command("tea pr create --title 'Fix'"));
        assert!(is_pr_create_command("tea -l codeberg pulls create --title 'Fix'"));
        assert!(!is_pr_create_command("tea pr list"));

        assert_eq!(
            extract_created_pull_urls(
                "glab mr create --fill",
                "Creating merge request...\nhttps://gitlab.com/org/sub/repo/-/merge_requests/19\n"
            ),
            vec![("org/sub/repo".into(), 19)]
        );
        assert_eq!(
            extract_created_pull_urls(
                "tea pr create --title 'Fix'",
                "Created PR https://codeberg.org/ada/icebow/pulls/7\n"
            ),
            vec![("ada/icebow".into(), 7)]
        );
    }
}
