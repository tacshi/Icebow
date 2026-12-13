//! Worktree lifecycle hooks (`alton.json` / `paseo.json`) and `.worktreeinclude` file copying.

use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::{git, out};

const SETUP_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2 * 60);
const POLL: Duration = Duration::from_millis(25);
const STDERR_TAIL: usize = 600;

#[derive(Debug, Default, Deserialize)]
struct ProjectConfig {
    #[serde(default)]
    worktree: WorktreeHooks,
}

#[derive(Debug, Default, Deserialize)]
struct WorktreeHooks {
    #[serde(default)]
    setup: Vec<String>,
    #[serde(default)]
    teardown: Vec<String>,
}

/// Copies untracked/ignored files matched by `.worktreeinclude` from `origin` into the freshly
/// created worktree `at`, without clobbering files already present in `at`.
/// Only reads `.worktreeinclude` from `origin` (never from `at`, which may hold an untrusted branch).
pub(super) fn copy_included(origin: &Path, at: &Path) -> Result<()> {
    let include = origin.join(".worktreeinclude");
    if !include.is_file() {
        return Ok(());
    }

    let listed = out(git(origin).args(["ls-files", "--others", "--ignored", "-z", "--exclude-from"]).arg(&include))
        .with_context(|| format!("could not read .worktreeinclude matches in {}", origin.display()))?;

    for entry in listed.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let Ok(rel_str) = std::str::from_utf8(entry) else { continue };
        let rel = Path::new(rel_str);
        if !is_safe_relative(rel) {
            continue;
        }
        let src = origin.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&src) else { continue };
        if !meta.file_type().is_file() {
            continue;
        }
        let dst = at.join(rel);
        if dst.exists() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("could not make folder {}", parent.display()))?;
        }
        std::fs::copy(&src, &dst).with_context(|| format!("could not copy {} into worktree", rel.display()))?;
    }
    Ok(())
}

fn is_safe_relative(path: &Path) -> bool {
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(part) if part != ".git" => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

/// Loads worktree hooks only from the trusted source checkout `origin`, never from `at`,
/// so an untrusted branch, PR, or agent edit inside a worktree cannot inject shell commands.
fn load_hooks(origin: &Path) -> Result<Option<(PathBuf, WorktreeHooks)>> {
    let candidates = [origin.join("alton.json"), origin.join("paseo.json")];
    let Some(path) = candidates.into_iter().find(|candidate| candidate.is_file()) else {
        return Ok(None);
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("could not read worktree config {}", path.display()))?;
    let parsed: ProjectConfig =
        serde_json::from_str(&text).with_context(|| format!("could not parse worktree config {}", path.display()))?;
    Ok(Some((path, parsed.worktree)))
}

/// Runs `worktree.setup` commands sequentially inside `at` after creation.
pub(super) fn run_setup(origin: &Path, at: &Path, branch: &str) -> Result<()> {
    let Some((_, hooks)) = load_hooks(origin)? else { return Ok(()) };
    run_all("setup", &hooks.setup, origin, at, branch, SETUP_TIMEOUT)
}

/// Runs `worktree.teardown` commands sequentially inside `at` before removal.
pub(super) fn run_teardown(origin: &Path, at: &Path, branch: &str) -> Result<()> {
    let Some((_, hooks)) = load_hooks(origin)? else { return Ok(()) };
    run_all("teardown", &hooks.teardown, origin, at, branch, TEARDOWN_TIMEOUT)
}

fn run_all(phase: &str, commands: &[String], origin: &Path, at: &Path, branch: &str, timeout: Duration) -> Result<()> {
    for cmd in commands {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            continue;
        }
        run_one(phase, trimmed, origin, at, branch, timeout)?;
    }
    Ok(())
}

fn run_one(phase: &str, script: &str, origin: &Path, at: &Path, branch: &str, timeout: Duration) -> Result<()> {
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new("sh");
        c.arg("-c").arg(script).process_group(0);
        c
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.arg("/C").raw_arg(format!("\"{script}\"")).creation_flags(0x0800_0000);
        c
    };

    command
        .current_dir(at)
        .env("ALTON_SOURCE_CHECKOUT_PATH", origin)
        .env("ALTON_WORKTREE_PATH", at)
        .env("ALTON_BRANCH_NAME", branch)
        .env("PASEO_SOURCE_CHECKOUT_PATH", origin)
        .env("PASEO_WORKTREE_PATH", at)
        .env("PASEO_BRANCH_NAME", branch)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().with_context(|| format!("could not start worktree {phase} hook `{script}`"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || read_limited(stdout_pipe));
    let stderr_reader = std::thread::spawn(move || read_limited(stderr_pipe));

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    kill_hook_process(&mut child);
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    bail!("worktree {phase} hook `{script}` timed out after {}s", timeout.as_secs());
                }
                std::thread::sleep(POLL);
            }
            Err(why) => {
                kill_hook_process(&mut child);
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(why).with_context(|| format!("worktree {phase} hook `{script}` failed while waiting"));
            }
        }
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();

    if status.success() {
        return Ok(());
    }
    let detail = tail_text(if stderr.trim().is_empty() { &stdout } else { &stderr });
    if detail.is_empty() {
        bail!("worktree {phase} hook `{script}` exited with {status}");
    }
    bail!("worktree {phase} hook `{script}` exited with {status}: {detail}");
}

fn kill_hook_process(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pgid) = libc::pid_t::try_from(child.id())
        && pgid > 0
    {
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

fn read_limited<R: Read>(reader: Option<R>) -> String {
    let Some(mut reader) = reader else { return String::new() };
    let mut buf = Vec::new();
    let _ = (&mut reader).take(64 * 1024).read_to_end(&mut buf);
    let _ = std::io::copy(&mut reader, &mut std::io::sink());
    String::from_utf8_lossy(&buf).into_owned()
}

fn tail_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= STDERR_TAIL {
        return trimmed.to_owned();
    }
    let mut start = trimmed.len() - STDERR_TAIL;
    while !trimmed.is_char_boundary(start) {
        start += 1;
    }
    format!("...{}", &trimmed[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_printing_over_128_kib_succeeds_without_sigpipe_and_timeout_kills_process_group() {
        let tmp = std::env::temp_dir().join(format!("alton-hooks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        #[cfg(unix)]
        {
            // Write > 128 KiB to stdout and stderr; previously closing the pipe at 64 KiB killed the child via SIGPIPE.
            run_one(
                "setup",
                "awk 'BEGIN { for (i = 0; i < 4000; i++) print \"0123456789abcdef0123456789abcdef0123456789\" }'",
                &tmp,
                &tmp,
                "feat/test",
                Duration::from_secs(10),
            )
            .expect("hook emitting > 128 KiB must not fail with SIGPIPE");

            // Spawn a background child holding stdout open and verify timeout kills the entire process group promptly.
            let started = Instant::now();
            let err = run_one("setup", "(sleep 30) & wait", &tmp, &tmp, "feat/test", Duration::from_millis(120))
                .expect_err("sleeping hook must time out");
            assert!(err.to_string().contains("timed out"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(5), "process-group kill should prevent pipe-drain hang");
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
