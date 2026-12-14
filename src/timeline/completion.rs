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
        alton_proto::checks::test_counts(&self.detail, self.kind)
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
    alton_proto::checks::check_kind(command)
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
