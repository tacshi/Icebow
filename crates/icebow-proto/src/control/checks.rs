//! Conservative classification of observed check commands (tests, builds, lints, formatters)
//! and runner summary parsing, shared between verified completion UI and host project intelligence.

use super::{StepDetail, StepStatus};

/// Classifies a single direct command invocation into a verification category (`Test`, `Test build`,
/// `Build`, `Check`, `Format`, `Diff check`). Rejects shell pipelines, redirects other than trailing
/// `2>&1`, command chaining (other than a simple `cd <dir> &&`), and masking patterns like `|| true`.
pub fn check_kind(command: &str) -> Option<&'static str> {
    invocation(command.trim(), true)
}

/// Normalizes a classified check command into a concise, worktree-independent, secret-safe command
/// string: unwraps outer `sh -c`/`zsh -lc` (including escaped quotes), strips trailing `2>&1`, drops
/// absolute/home `cd <checkout> &&` prefixes so temporary sibling worktree paths are never advertised,
/// rejects `cd ..` escapes, strips leading `KEY=VALUE` environment variable assignments, redacts
/// inline URL credentials and secret flag/parameter values, and collapses repeated whitespace.
pub fn normalize_check_command(command: &str) -> Option<String> {
    let unwrapped = unwrap_invocation(command.trim(), true)?;
    check_kind(&unwrapped)?;
    let portable = strip_nonportable_cd(&unwrapped)?;
    check_kind(portable)?;
    let sanitized = sanitize_portable_command(portable)?;
    check_kind(&sanitized)?;
    Some(sanitized)
}

/// Parses Rust `libtest` summary totals (`(passed, failed)`) from uncut completed test output.
pub fn test_counts(detail: &StepDetail, kind: &str) -> Option<(u64, u64)> {
    if kind != "Test" || detail.cut || detail.status == StepStatus::Running {
        return None;
    }
    let mut totals = None;
    for line in detail.output.as_deref()?.lines() {
        let Some(summary) = line.trim().strip_prefix("test result: ") else { continue };
        let fields = summary.split_whitespace().collect::<Vec<_>>();
        let ["ok." | "FAILED.", passed, "passed;", failed, "failed;", ..] = fields.as_slice() else { return None };
        let (p, f) = totals.get_or_insert((0u64, 0u64));
        *p = p.checked_add(passed.parse().ok()?)?;
        *f = f.checked_add(failed.parse().ok()?)?;
    }
    totals
}

fn is_env_assignment(word: &str) -> bool {
    let Some((key, value)) = word.split_once('=') else { return false };
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !value.contains(['&', '>', '\'', '"', '\\'])
}

fn strip_leading_env(mut command: &str) -> Option<&str> {
    loop {
        command = command.trim_start();
        if command.is_empty() {
            return None;
        }
        let end = command.find(char::is_whitespace).unwrap_or(command.len());
        let word = &command[..end];
        if is_env_assignment(word) {
            command = &command[end..];
            continue;
        }
        return Some(command);
    }
}

fn unwrap_invocation(command: &str, allow_shell: bool) -> Option<String> {
    if command.contains(['\n', '\r', ';', '|', '`', '$', '(', ')', '<', '#']) {
        return None;
    }
    let command = command.strip_suffix(" 2>&1").unwrap_or(command).trim();
    if allow_shell {
        let after_env = strip_leading_env(command)?;
        let first = after_env.split_whitespace().next()?;
        let executable = first.rsplit(['/', '\\']).next()?;
        if matches!(executable, "sh" | "bash" | "zsh") {
            let parts = shell_words::split(after_env).ok()?;
            let [_, flag, inner] = parts.as_slice() else { return None };
            if !matches!(flag.as_str(), "-c" | "-lc") {
                return None;
            }
            return unwrap_invocation(inner.trim(), false);
        }
    }
    Some(command.to_owned())
}

fn is_sensitive_key(name: &str) -> bool {
    let lower = name.trim_start_matches('-').to_ascii_lowercase().replace('-', "_");
    [
        "key",
        "token",
        "secret",
        "pass",
        "pwd",
        "auth",
        "cred",
        "cookie",
        "bearer",
        "dsn",
        "database_url",
        "db_url",
        "conn",
        "private",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn looks_like_secret_token(val: &str) -> bool {
    let trimmed = val.trim_matches(['"', '\'']);
    if trimmed.len() >= 12
        && [
            "sk-",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "glpat-",
            "xoxb-",
            "xoxp-",
            "xoxa-",
            "xoxr-",
            "AKIA",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return true;
    }
    // Three-segment base64url JWTs (`eyJ...`).
    trimmed.starts_with("eyJ") && trimmed.split('.').count() == 3 && trimmed.len() >= 24
}

fn redact_url_credentials(word: &str) -> String {
    let Some(scheme_sep) = word.find("://") else { return word.to_owned() };
    let after_scheme = &word[scheme_sep + 3..];
    let authority_end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let Some(at_pos) = authority.rfind('@') else { return word.to_owned() };
    if at_pos == 0 {
        return word.to_owned();
    }
    format!("{}://[REDACTED]@{}", &word[..scheme_sep], &after_scheme[at_pos + 1..])
}

fn sanitize_portable_command(portable: &str) -> Option<String> {
    let (cd_prefix, body) = if let Some((cd, rest)) = portable.split_once("&&") {
        let cd_norm = cd.split_whitespace().collect::<Vec<_>>().join(" ");
        (Some(cd_norm), rest)
    } else {
        (None, portable)
    };
    let after_env = strip_leading_env(body)?;
    let raw_words: Vec<&str> = after_env.split_whitespace().collect();
    let (&exe, args) = raw_words.split_first()?;
    let mut out = Vec::with_capacity(raw_words.len());
    out.push(exe.to_owned());
    let mut redact_next = false;
    for &arg in args {
        if redact_next {
            out.push("[REDACTED]".to_owned());
            redact_next = false;
            continue;
        }
        if arg.starts_with('-') {
            if let Some((flag, val)) = arg.split_once('=') {
                if is_sensitive_key(flag) || looks_like_secret_token(val) {
                    out.push(format!("{flag}=[REDACTED]"));
                } else {
                    out.push(format!("{flag}={}", redact_url_credentials(val)));
                }
            } else {
                if is_sensitive_key(arg) {
                    redact_next = true;
                }
                out.push(arg.to_owned());
            }
            continue;
        }
        if let Some((key, val)) = arg.split_once('=')
            && key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            if is_sensitive_key(key) || looks_like_secret_token(val) {
                out.push(format!("{key}=[REDACTED]"));
            } else {
                out.push(format!("{key}={}", redact_url_credentials(val)));
            }
            continue;
        }
        if looks_like_secret_token(arg) {
            out.push("[REDACTED]".to_owned());
        } else {
            out.push(redact_url_credentials(arg));
        }
    }
    let joined = out.join(" ");
    Some(match cd_prefix {
        Some(cd) => format!("{cd} && {joined}"),
        None => joined,
    })
}

fn strip_nonportable_cd(command: &str) -> Option<&str> {
    let Some((cd, rest)) = command.split_once("&&") else {
        return Some(command);
    };
    let mut parts = cd.split_whitespace();
    if parts.next() != Some("cd") {
        return None;
    }
    let dir = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if dir == ".." || dir.starts_with("../") || dir.starts_with("..\\") {
        return None;
    }
    let is_absolute_or_home = dir.starts_with('/')
        || dir.starts_with('~')
        || dir.starts_with('\\')
        || (dir.len() >= 3
            && dir.as_bytes()[0].is_ascii_alphabetic()
            && dir.as_bytes()[1] == b':'
            && matches!(dir.as_bytes()[2], b'/' | b'\\'));
    if is_absolute_or_home { Some(rest.trim_start()) } else { Some(command) }
}

fn invocation(command: &str, allow_shell: bool) -> Option<&'static str> {
    if command.contains(['\n', '\r', ';', '|', '`', '$', '(', ')', '<', '#']) {
        return None;
    }
    let command = command.strip_suffix(" 2>&1").unwrap_or(command).trim_end();
    let command = if let Some((cd, rest)) = command.split_once("&&") {
        let mut parts = cd.split_whitespace();
        if parts.next() != Some("cd")
            || parts.next().is_none()
            || parts.next().is_some()
            || cd.contains(['&', '>', '\'', '"', '\\'])
        {
            return None;
        }
        rest.trim_start()
    } else {
        command
    };
    let after_env = strip_leading_env(command)?;
    let mut words = after_env.split_whitespace();
    let first = words.next()?;
    let executable = first.rsplit(['/', '\\']).next()?;
    if allow_shell && matches!(executable, "sh" | "bash" | "zsh") {
        let parts = shell_words::split(after_env).ok()?;
        let [_, flag, inner] = parts.as_slice() else { return None };
        if !matches!(flag.as_str(), "-c" | "-lc") {
            return None;
        }
        return invocation(inner.trim(), false);
    }
    if after_env.contains(['&', '>']) {
        return None;
    }
    let args = words.collect::<Vec<_>>();
    match (executable, args.as_slice()) {
        ("make", ["test", ..]) | ("npx", ["vitest" | "jest", ..]) | ("uv", ["run", "pytest", ..]) => Some("Test"),
        ("make", ["check" | "lint", ..]) => Some("Check"),
        ("make", ["build", ..]) => Some("Build"),
        ("cargo", ["test", rest @ ..]) if rest.contains(&"--no-run") => Some("Test build"),
        ("cargo" | "go" | "swift" | "flutter" | "dart" | "dotnet" | "bun" | "npm" | "pnpm" | "yarn", ["test", ..])
        | ("npm" | "pnpm" | "yarn" | "bun", ["run", "test", ..])
        | ("python" | "python3", ["-m", "pytest" | "unittest", ..])
        | ("node", ["--test", ..])
        | ("pytest" | "jest" | "vitest", _) => Some("Test"),
        ("cargo" | "go" | "swift" | "flutter" | "dotnet" | "bun" | "pnpm" | "yarn", ["build", ..])
        | ("npm" | "pnpm" | "yarn" | "bun", ["run", "build", ..]) => Some("Build"),
        ("cargo", ["check" | "clippy", ..])
        | ("flutter" | "dart", ["analyze", ..])
        | ("npm" | "pnpm" | "yarn" | "bun", ["run", "lint" | "check" | "typecheck", ..])
        | ("go", ["vet", ..])
        | ("eslint" | "golangci-lint" | "deslop-please", _) => Some("Check"),
        ("cargo", ["fmt", rest @ ..]) if rest.contains(&"--check") => Some("Format"),
        ("git", ["diff", rest @ ..]) if rest.contains(&"--check") => Some("Diff check"),
        ("xcodebuild", _) if args.contains(&"test") => Some("Test"),
        ("xcodebuild", _) if args.contains(&"build") => Some("Build"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_commands_require_a_direct_invocation() {
        for cmd in ["echo cargo test", "cargo test || true", "pytest | tail", "cargo test; echo ok", "cat test.log"] {
            assert_eq!(check_kind(cmd), None);
        }
        for cmd in [
            "cargo test 2>&1",
            "RUST_LOG=debug cargo test",
            "cd crates/foo && cargo test",
            "make test",
            "npx vitest",
            "uv run pytest",
            r#"/bin/zsh -lc "cargo test""#,
            "sh -c 'pytest 2>&1'",
        ] {
            assert_eq!(check_kind(cmd), Some("Test"), "{cmd}");
        }
        for cmd in [
            "sh -c 'cargo test || true'",
            "cargo test && echo ok",
            "cd x && pytest | tail",
            "sh -c 'echo ok' cargo test",
            "pytest &",
        ] {
            assert_eq!(check_kind(cmd), None, "{cmd}");
        }
        assert_eq!(check_kind("make check"), Some("Check"));
        assert_eq!(check_kind("cargo test --no-run"), Some("Test build"));
        assert_eq!(check_kind("/usr/bin/python3 -m pytest -q"), Some("Test"));
        assert_eq!(check_kind("npm run build"), Some("Build"));
    }

    #[test]
    fn normalize_unwraps_escaped_quotes_and_strips_absolute_worktree_cd() {
        assert_eq!(
            normalize_check_command(r#"/bin/zsh -lc "cargo  test -p icebowd 2>&1""#).as_deref(),
            Some("cargo test -p icebowd")
        );
        assert_eq!(
            normalize_check_command(r#"/bin/zsh -lc "cargo test -- \"my_filter\" 2>&1""#).as_deref(),
            Some(r#"cargo test -- "my_filter""#)
        );
        assert_eq!(
            normalize_check_command("cd /Users/ada/.icebow/worktrees/w41/Icebow && cargo test -p icebowd 2>&1")
                .as_deref(),
            Some("cargo test -p icebowd")
        );
        assert_eq!(normalize_check_command("cd ~/code/Icebow && make check").as_deref(), Some("make check"));
        assert_eq!(
            normalize_check_command("cd crates/icebowd && cargo test").as_deref(),
            Some("cd crates/icebowd && cargo test")
        );
        assert_eq!(normalize_check_command("cd ../other && cargo test"), None);
        assert_eq!(normalize_check_command("make check 2>&1").as_deref(), Some("make check"));
        assert_eq!(normalize_check_command("echo cargo test"), None);
    }

    #[test]
    fn normalize_strips_leading_env_assignments_and_redacts_inline_credentials() {
        assert_eq!(
            normalize_check_command("OPENAI_API_KEY=sk-secret1234567890 RUST_LOG=debug cargo test -p icebowd")
                .as_deref(),
            Some("cargo test -p icebowd")
        );
        assert_eq!(
            normalize_check_command("DATABASE_URL=postgres://admin:s3cr3t@db.internal:5432/app pytest -q").as_deref(),
            Some("pytest -q")
        );
        assert_eq!(
            normalize_check_command("cd crates/icebowd && GITHUB_TOKEN=ghp_1234567890abcdef cargo test").as_deref(),
            Some("cd crates/icebowd && cargo test")
        );
        assert_eq!(
            normalize_check_command(
                r#"OPENAI_API_KEY=sk-outer12345678 /bin/zsh -lc "DATABASE_URL=postgres://u:p@h/db cargo test 2>&1""#
            )
            .as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            normalize_check_command(
                "pytest --db-url=postgres://user:hunter2@localhost:5432/test --api-key sk-live1234567890"
            )
            .as_deref(),
            Some("pytest --db-url=[REDACTED] --api-key [REDACTED]")
        );
        assert_eq!(
            normalize_check_command("pytest --endpoint=https://user:pass@example.com/v1").as_deref(),
            Some("pytest --endpoint=https://[REDACTED]@example.com/v1")
        );
        assert_eq!(
            normalize_check_command("make test API_TOKEN=secret-val SUITE=unit").as_deref(),
            Some("make test API_TOKEN=[REDACTED] SUITE=unit")
        );
    }

    #[test]
    fn test_counts_sums_runner_summaries_only_for_uncut_output() {
        let mut detail = StepDetail {
            output: Some(
                "test result: ok. 2 passed; 0 failed; 0 ignored\ntest result: FAILED. 1 passed; 1 failed; 0 ignored"
                    .into(),
            ),
            ..Default::default()
        };
        assert_eq!(test_counts(&detail, "Test"), Some((3, 1)));
        detail.cut = true;
        assert_eq!(test_counts(&detail, "Test"), None);
        detail.cut = false;
        detail.output = Some("All 12 tests passed".into());
        assert_eq!(test_counts(&detail, "Test"), None);
    }
}
