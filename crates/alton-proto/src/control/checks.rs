//! Conservative classification of observed check commands (tests, builds, lints, formatters)
//! and runner summary parsing, shared between verified completion UI and host project intelligence.

use super::{StepDetail, StepStatus};

/// Classifies a single direct command invocation into a verification category (`Test`, `Test build`,
/// `Build`, `Check`, `Format`, `Diff check`). Rejects shell pipelines, redirects other than trailing
/// `2>&1`, command chaining (other than a simple `cd <dir> &&`), and masking patterns like `|| true`.
pub fn check_kind(command: &str) -> Option<&'static str> {
    invocation(command.trim(), true)
}

/// Normalizes a classified check command into a concise, worktree-independent command string:
/// unwraps outer `sh -c`/`zsh -lc` (including escaped quotes), strips trailing `2>&1`, drops
/// absolute/home `cd <checkout> &&` prefixes so temporary sibling worktree paths are never
/// advertised, rejects `cd ..` escapes, and collapses repeated whitespace.
pub fn normalize_check_command(command: &str) -> Option<String> {
    let unwrapped = unwrap_invocation(command.trim(), true)?;
    check_kind(&unwrapped)?;
    let portable = strip_nonportable_cd(&unwrapped)?;
    check_kind(portable)?;
    Some(portable.split_whitespace().collect::<Vec<_>>().join(" "))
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

fn unwrap_invocation(command: &str, allow_shell: bool) -> Option<String> {
    if command.contains(['\n', '\r', ';', '|', '`', '$', '(', ')', '<', '#']) {
        return None;
    }
    let command = command.strip_suffix(" 2>&1").unwrap_or(command).trim();
    if allow_shell {
        let mut words = command.split_whitespace();
        let first = words.next()?;
        let executable = first.rsplit(['/', '\\']).next()?;
        if matches!(executable, "sh" | "bash" | "zsh") {
            let parts = shell_words::split(command).ok()?;
            let [_, flag, inner] = parts.as_slice() else { return None };
            if !matches!(flag.as_str(), "-c" | "-lc") {
                return None;
            }
            return unwrap_invocation(inner.trim(), false);
        }
    }
    Some(command.to_owned())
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
    let mut words = command.split_whitespace();
    let first = loop {
        let word = words.next()?;
        if let Some((key, value)) = word.split_once('=')
            && key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !value.contains(['&', '>', '\'', '"', '\\'])
        {
            continue;
        }
        break word;
    };
    let executable = first.rsplit(['/', '\\']).next()?;
    if allow_shell && matches!(executable, "sh" | "bash" | "zsh") {
        let parts = shell_words::split(command).ok()?;
        let [_, flag, inner] = parts.as_slice() else { return None };
        if !matches!(flag.as_str(), "-c" | "-lc") {
            return None;
        }
        return invocation(inner.trim(), false);
    }
    if command.contains(['&', '>']) {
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
            normalize_check_command(r#"/bin/zsh -lc "cargo  test -p altond 2>&1""#).as_deref(),
            Some("cargo test -p altond")
        );
        assert_eq!(
            normalize_check_command(r#"/bin/zsh -lc "cargo test -- \"my_filter\" 2>&1""#).as_deref(),
            Some(r#"cargo test -- "my_filter""#)
        );
        assert_eq!(
            normalize_check_command("cd /Users/ada/.alton/worktrees/w41/Alton && cargo test -p altond 2>&1").as_deref(),
            Some("cargo test -p altond")
        );
        assert_eq!(normalize_check_command("cd ~/code/Alton && make check").as_deref(), Some("make check"));
        assert_eq!(
            normalize_check_command("cd crates/altond && cargo test").as_deref(),
            Some("cd crates/altond && cargo test")
        );
        assert_eq!(normalize_check_command("cd ../other && cargo test"), None);
        assert_eq!(normalize_check_command("make check 2>&1").as_deref(), Some("make check"));
        assert_eq!(normalize_check_command("echo cargo test"), None);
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
