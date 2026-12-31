//! What `watch_background` is asked for: to watch what already runs, which is never asked about, or
//! to start a command itself, which may be.

use serde_json::Value;

use super::{WATCH_BACKGROUND, busy, collect_tool_input_objects, own_inner};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatchKind {
    /// A GitHub Actions run.
    Workflow,
    /// A process that already runs on this computer.
    Process,
    /// A shell command, which Icebow starts.
    Command,
}

impl WatchKind {
    /// The kind called `named`, or without a name, the one that fits what is given. None for a name
    /// that is not known.
    pub(crate) fn of(named: &str, command: Option<&str>, pid: Option<u64>) -> Option<Self> {
        Some(match named.trim().to_ascii_lowercase().as_str() {
            "workflow" | "release" | "ci" | "actions" => Self::Workflow,
            "process" | "pid" => Self::Process,
            "command" | "shell" | "cmd" => Self::Command,
            "" if command.is_some_and(|line| !line.trim().is_empty()) => Self::Command,
            "" if pid.is_some() => Self::Process,
            "" => Self::Workflow,
            _ => return None,
        })
    }
}

/// What of a call's arguments says what it is for.
const TELLING: [&str; 8] = ["kind", "command", "pid", "run_id", "workflow", "branch", "repo", "stop"];

/// How the person is told of `call`, when it only watches what already runs. A call whose arguments
/// do not say so is not taken for one, and neither is one that stops watches, whatever else it says:
/// that ends the commands among them.
pub(super) fn only_watches(call: &Value) -> Option<&'static str> {
    let watch = |tool: &str| if tool == WATCH_BACKGROUND { busy(tool) } else { None };
    let (_, told) = own_inner(call, true, watch)?;
    let mut parsed = Vec::new();
    let given = collect_tool_input_objects(call, &mut parsed);
    let mut kinds = given
        .into_iter()
        .filter(|given| TELLING.iter().any(|key| !given[*key].is_null()))
        .map(|given| {
            if !given["stop"].is_null() && given["stop"] != false {
                return None;
            }
            let kind = given["kind"].as_str().unwrap_or_default();
            WatchKind::of(kind, given["command"].as_str(), given["pid"].as_u64())
        })
        .peekable();
    kinds.peek()?;
    kinds.all(|kind| matches!(kind, Some(WatchKind::Workflow | WatchKind::Process))).then_some(told)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_watch_without_a_kind_is_the_one_that_fits_what_is_given() {
        assert_eq!(WatchKind::of("", None, None), Some(WatchKind::Workflow));
        assert_eq!(WatchKind::of("", None, Some(42)), Some(WatchKind::Process));
        assert_eq!(WatchKind::of("", Some("make"), Some(42)), Some(WatchKind::Command));
        assert_eq!(WatchKind::of(" Process ", Some("make"), Some(42)), Some(WatchKind::Process));
        assert_eq!(WatchKind::of("sleep", Some("make"), None), None);
    }

    #[test]
    fn only_a_call_that_says_it_starts_nothing_only_watches() {
        let call = |given: Value| json!({ "name": "mcp__icebow__watch_background", "rawInput": given });
        for watches in [
            json!({ "kind": "process", "pid": 42 }),
            json!({ "pid": 42 }),
            json!({ "kind": "workflow", "run_id": 7 }),
            json!({ "workflow": "release.yml" }),
            json!({ "branch": "main" }),
            json!({ "repo": "studio/tides", "stop": false }),
        ] {
            assert_eq!(only_watches(&call(watches.clone())), busy(WATCH_BACKGROUND), "{watches}");
        }
        for not in [
            json!({ "kind": "command", "command": "make" }),
            json!({ "command": "make" }),
            json!({ "command": "make", "pid": 42 }),
            json!({ "kind": "sleep", "pid": 42 }),
            json!({ "pid": 42, "arguments": { "kind": "shell", "command": "make" } }),
            json!({ "stop": true }),
            json!({ "kind": "workflow", "stop": true }),
            json!({ "pid": 42, "arguments": { "stop": true, "task": "watch-1" } }),
            json!({}),
            Value::Null,
        ] {
            assert_eq!(only_watches(&call(not.clone())), None, "{not}");
        }
        let other = json!({ "name": "mcp__other__watch_background", "rawInput": { "pid": 42 } });
        assert_eq!(only_watches(&other), None);
    }
}
