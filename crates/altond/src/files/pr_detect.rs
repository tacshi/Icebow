//! Shell command inspection for GitHub PR creation (`gh pr create` and `gh api` POSTs to
//! `repos/<owner>/<repo>/pulls`) used to link newly created PRs to the active session immediately.

use super::github::extract_github_pull_urls;

/// Whether `command` contains a GitHub PR-creating invocation (`gh pr create`, or `gh api`
/// creating a pull request at `repos/<owner>/<repo>/pulls`).
pub(crate) fn is_pr_create_command(command: &str) -> bool {
    split_shell_segments(command).into_iter().any(|words| segment_creates_pr(&words))
}

/// Extracts GitHub pull request `(owner/repo, number)` pairs created by a shell command step.
/// Returns empty when `command` is not a PR-creating command.
pub(crate) fn extract_created_pull_urls(command: &str, output: &str) -> Vec<(String, u64)> {
    if !is_pr_create_command(command) {
        return Vec::new();
    }
    extract_github_pull_urls(output)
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

fn is_gh_program(word: &str) -> bool {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.eq_ignore_ascii_case("gh") || base.eq_ignore_ascii_case("gh.exe")
}

fn is_repos_pulls_endpoint(raw: &str) -> bool {
    let path = raw.trim_start_matches('/').split(['?', '#']).next().unwrap_or("");
    let mut parts = path.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("repos"), Some(owner), Some(repo), Some("pulls"), None) if !owner.is_empty() && !repo.is_empty()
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
    if !is_gh_program(prog) {
        return false;
    }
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
        if matches!(s, "-R" | "--repo" | "--hostname") {
            let _ = args.next();
            continue;
        }
        if s.starts_with('-') {
            continue;
        }
        positionals.push(s);
    }
    match positionals.as_slice() {
        ["pr", "create", ..] => true,
        ["api", rest @ ..] => {
            !explicit_non_post && has_post_or_field && rest.iter().any(|p| is_repos_pulls_endpoint(p))
        }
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
    }
}
