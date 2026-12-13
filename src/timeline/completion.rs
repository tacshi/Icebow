use alton_client::{By, Step};
use alton_proto::{StepDetail, StepKind, StepStatus};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Completion {
    pub answer: u64,
    pub previous: u64,
    pub accepted: bool,
    pub checks: Vec<Check>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub kind: &'static str,
    pub detail: StepDetail,
}

impl Check {
    /// Cargo can emit one libtest summary per target. A cut preview may omit whole targets.
    pub fn test_counts(&self) -> Option<(u64, u64)> {
        if self.kind != "Test" || self.detail.cut || self.detail.status == StepStatus::Running {
            return None;
        }
        let mut totals = None;
        for line in self.detail.output.as_deref()?.lines() {
            let Some(summary) = line.trim().strip_prefix("test result: ") else { continue };
            let fields = summary.split_whitespace().collect::<Vec<_>>();
            let ["ok." | "FAILED.", passed, "passed;", failed, "failed;", ..] = fields.as_slice() else { return None };
            let (p, f) = totals.get_or_insert((0u64, 0u64));
            *p = p.checked_add(passed.parse().ok()?)?;
            *f = f.checked_add(failed.parse().ok()?)?;
        }
        totals
    }

    pub fn failed(&self) -> bool {
        self.detail.status == StepStatus::Failed || self.detail.exit_code.is_some_and(|code| code != 0)
    }

    pub fn succeeded(&self) -> bool {
        self.detail.status == StepStatus::Done && self.detail.exit_code == Some(0)
    }
}

impl Completion {
    pub fn latest(&self) -> impl Iterator<Item = &Check> {
        let mut seen = std::collections::HashSet::new();
        self.checks.iter().rev().filter(move |c| {
            let d = &c.detail;
            seen.insert((d.computer.as_deref(), d.cwd.as_deref(), d.command.as_deref().map(str::trim)))
        })
    }
}

// Only unwrap forms where the status still reflects the check. Never evaluate shell input.
fn kind(command: &str) -> Option<&'static str> {
    invocation(command.trim(), true)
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

pub(crate) fn report(steps: &[Step]) -> Option<Completion> {
    let start = steps.iter().rposition(|s| s.by == By::Person).map_or(0, |i| i + 1);
    let recent = &steps[start..];
    let end = recent.iter().rposition(|s| s.by == By::Answer)?;
    let answer = recent[end].seq;
    let (previous, accepted) = recent[end + 1..]
        .iter()
        .rev()
        .find_map(|s| match s.by {
            By::CompletionReview { answer: a, accepted } if a == answer => Some((s.seq, accepted)),
            _ => None,
        })
        .unwrap_or_default();
    let checks = recent[..end]
        .iter()
        .filter_map(|s| {
            let detail = s.detail.as_ref()?;
            if s.by != By::Agent || detail.kind != Some(StepKind::Command) {
                return None;
            }
            Some(Check { kind: kind(detail.command.as_deref()?)?, detail: detail.clone() })
        })
        .collect();
    Some(Completion { answer, previous, accepted, checks })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_sums_runner_summaries_only_for_uncut_output() {
        let mut check=Check{kind:"Test",detail:StepDetail{output:Some("test result: ok. 2 passed; 0 failed; 0 ignored\ntest result: FAILED. 1 passed; 1 failed; 0 ignored".into()),..Default::default()}};
        assert_eq!(check.test_counts(), Some((3, 1)));
        check.detail.cut = true;
        assert_eq!(check.test_counts(), None);
        check.detail.cut = false;
        check.detail.output = Some("All 12 tests passed".into());
        assert_eq!(check.test_counts(), None);
    }

    #[test]
    fn completion_commands_require_a_direct_invocation() {
        for cmd in ["echo cargo test", "cargo test || true", "pytest | tail", "cargo test; echo ok", "cat test.log"] {
            assert_eq!(kind(cmd), None);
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
            assert_eq!(kind(cmd), Some("Test"), "{cmd}");
        }
        for cmd in [
            "sh -c 'cargo test || true'",
            "cargo test && echo ok",
            "cd x && pytest | tail",
            "sh -c 'echo ok' cargo test",
            "pytest &",
        ] {
            assert_eq!(kind(cmd), None, "{cmd}");
        }
        assert_eq!(kind("make check"), Some("Check"));
        assert_eq!(kind("cargo test --no-run"), Some("Test build"));
        assert_eq!(kind("/usr/bin/python3 -m pytest -q"), Some("Test"));
        assert_eq!(kind("npm run build"), Some("Build"));
    }
}
