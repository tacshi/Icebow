//! Zero-token pre-flight gate evaluation (`Gate::NewCommits`, `Gate::Command`) with bounded
//! timeouts and safe pipe draining.

use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use icebow_proto::{Branching, Gate, GateCheck, GateVerdict, ProjectId};

use crate::{files, host::shared::Shared};

pub(super) const GATE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const MAX_GATE_COMMAND: usize = 2_000;
const MAX_ERR_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GateOutcome {
    Run { commit_sha: Option<String>, detail: String },
    Skip { detail: String },
    Fail { why: String },
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn read_capped(mut reader: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < MAX_ERR_BYTES {
                        let take = (MAX_ERR_BYTES - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&buf).trim().to_owned());
    });
    rx
}

fn run_command_gate(run: &str, cwd: Option<&Path>, timeout: Duration) -> GateOutcome {
    let mut cmd = {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("cmd");
            // `cmd` reads its line as written: quotes escaped the usual way would reach the command
            // as part of its words. `/S` strips the outer pair alone.
            c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{run}\"")).creation_flags(0x0800_0000);
            c
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let mut c = Command::new("sh");
            c.args(["-c", run]).process_group(0);
            c
        }
        #[cfg(not(any(windows, unix)))]
        {
            let mut c = Command::new("sh");
            c.args(["-c", run]);
            c
        }
    };
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(why) => return GateOutcome::Fail { why: format!("Could not run check command: {why}") },
    };
    let tree = crate::machine::terminals::Tree::of(Some(child.id()));
    let stdout_rx = child.stdout.take().map(read_capped);
    let stderr_rx = child.stderr.take().map(read_capped);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some(tree) = &tree {
                    tree.end();
                }
                break Ok(status);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    if let Some(tree) = &tree {
                        tree.end();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(format!("Check command timed out after {} seconds.", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(why) => {
                if let Some(tree) = &tree {
                    tree.end();
                }
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("Could not wait on check command: {why}"));
            }
        }
    };
    let pipe_grace = Duration::from_millis(200);
    let _ = stdout_rx.and_then(|rx| rx.recv_timeout(pipe_grace).ok());
    let stderr = stderr_rx.and_then(|rx| rx.recv_timeout(pipe_grace).ok()).unwrap_or_default();
    match status {
        Err(why) => GateOutcome::Fail { why },
        Ok(exit) => match exit.code() {
            Some(0) => GateOutcome::Run { commit_sha: None, detail: "Check exited 0".to_owned() },
            Some(1) => GateOutcome::Skip { detail: "Check exited 1".to_owned() },
            Some(code) => {
                let first_line = stderr.lines().next().unwrap_or_default().trim();
                let why = if first_line.is_empty() {
                    format!("Check command exited {code}.")
                } else {
                    format!("Check command exited {code}: {first_line}")
                };
                GateOutcome::Fail { why }
            }
            None => GateOutcome::Fail { why: "Check command was terminated by a signal.".to_owned() },
        },
    }
}

fn project_path(shared: &Shared, projects: &[ProjectId]) -> Result<Option<String>, String> {
    let Some(first) = projects.first() else { return Ok(None) };
    let known = shared.store().projects().map_err(|why| format!("Could not read projects: {why}"))?;
    let Some(found) = known.into_iter().find(|p| p.id == *first) else {
        return Err("That project is no longer on this host.".to_owned());
    };
    Ok(Some(found.path))
}

pub(super) fn evaluate_gate(
    shared: &Shared,
    schedule_id: Option<&str>,
    projects: &[ProjectId],
    branching: Option<&Branching>,
    gate: &Gate,
) -> (GateOutcome, u64) {
    evaluate_gate_with_timeout(shared, schedule_id, projects, branching, gate, GATE_TIMEOUT)
}

pub(super) fn evaluate_gate_with_timeout(
    shared: &Shared,
    schedule_id: Option<&str>,
    projects: &[ProjectId],
    branching: Option<&Branching>,
    gate: &Gate,
    timeout: Duration,
) -> (GateOutcome, u64) {
    let started = Instant::now();
    let outcome = match gate {
        Gate::Unknown => {
            GateOutcome::Fail { why: "Update Icebow on this computer to evaluate this schedule check.".to_owned() }
        }
        Gate::NewCommits => match project_path(shared, projects) {
            Err(why) => GateOutcome::Fail { why },
            Ok(None) => GateOutcome::Fail { why: "Choose a project to watch for new commits.".to_owned() },
            Ok(Some(path)) => {
                let own_branch = branching.is_some_and(|b| *b != Branching::Here);
                match files::schedule_head_commit(Path::new(&path), own_branch) {
                    Err(why) => GateOutcome::Fail { why: format!("Could not check git commits: {why}") },
                    Ok(None) => GateOutcome::Fail { why: "That project is not a git repository.".to_owned() },
                    Ok(Some(sha)) => {
                        let prev = schedule_id
                            .filter(|id| !id.is_empty())
                            .and_then(|id| shared.store().last_schedule_commit(id).ok().flatten());
                        if prev.as_deref() == Some(sha.as_str()) {
                            GateOutcome::Skip { detail: format!("No new commits since {}", short_sha(&sha)) }
                        } else {
                            let detail = match prev {
                                Some(old) => format!("New commits ({} \u{2192} {})", short_sha(&old), short_sha(&sha)),
                                None => format!("At commit {} (first checked run)", short_sha(&sha)),
                            };
                            GateOutcome::Run { commit_sha: Some(sha), detail }
                        }
                    }
                }
            }
        },
        Gate::Command { run } => {
            let trimmed = run.trim();
            if trimmed.is_empty() {
                GateOutcome::Fail { why: "Check command is empty.".to_owned() }
            } else {
                match project_path(shared, projects) {
                    Err(why) => GateOutcome::Fail { why },
                    Ok(cwd) => run_command_gate(trimmed, cwd.as_deref().map(Path::new), timeout),
                }
            }
        }
    };
    (outcome, u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn check_gate(
    shared: &Shared,
    schedule_id: Option<&str>,
    projects: &[ProjectId],
    branching: Option<&Branching>,
    gate: &Gate,
) -> GateCheck {
    let (outcome, elapsed_ms) = evaluate_gate(shared, schedule_id, projects, branching, gate);
    match outcome {
        GateOutcome::Run { detail, .. } => GateCheck { verdict: GateVerdict::Run, detail, elapsed_ms },
        GateOutcome::Skip { detail } => GateCheck { verdict: GateVerdict::Skip, detail, elapsed_ms },
        GateOutcome::Fail { why } => GateCheck { verdict: GateVerdict::Fail, detail: why, elapsed_ms },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_gate_distinguishes_run_skip_fail_and_timeout() {
        // Each is for the shell that runs it: `cmd` has no `;` or `sleep`.
        let (boom, slow, slow_pipeline) = if cfg!(windows) {
            (r#"echo "boom">&2 & exit 127"#, "ping -n 6 127.0.0.1 >nul", "ping -n 7 127.0.0.1 | findstr x")
        } else {
            (r#"echo '"boom"' >&2; exit 127"#, "sleep 5", "sleep 6 | cat")
        };
        assert!(matches!(run_command_gate("exit 0", None, GATE_TIMEOUT), GateOutcome::Run { .. }));
        assert!(matches!(run_command_gate("exit 1", None, GATE_TIMEOUT), GateOutcome::Skip { .. }));
        match run_command_gate(boom, None, GATE_TIMEOUT) {
            GateOutcome::Fail { why } => assert_eq!(why, r#"Check command exited 127: "boom""#),
            other => panic!("expected Fail, got {other:?}"),
        }
        match run_command_gate(slow, None, Duration::from_millis(120)) {
            GateOutcome::Fail { why } => assert!(why.contains("timed out"), "{why}"),
            other => panic!("expected timeout Fail, got {other:?}"),
        }
        // Pipeline with child processes holding stdout/stderr must still terminate within timeout.
        let started = Instant::now();
        match run_command_gate(slow_pipeline, None, Duration::from_millis(200)) {
            GateOutcome::Fail { why } => assert!(why.contains("timed out"), "{why}"),
            other => panic!("expected pipeline timeout Fail, got {other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(2), "pipeline hung past timeout: {:?}", started.elapsed());
    }
}
