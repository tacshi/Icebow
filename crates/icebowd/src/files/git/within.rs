//! Runs a program that may take its time, and never longer than it is given.

use std::{
    io::{self, Read},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

use crate::machine::terminals::Tree;

/// How often a program is asked whether it ended.
const POLL: Duration = Duration::from_millis(20);
/// How long what a program printed is waited for once it ended: one it left running may hold on to
/// where it prints for as long as it likes.
const DRAINS_FOR: Duration = Duration::from_secs(2);
/// The most kept of what a program prints.
const KEPT: usize = 64 * 1024;

/// How a program ended, and what it printed until then.
pub(in crate::files) struct Ended {
    /// None for one that was stopped as its time was up.
    pub status: Option<ExitStatus>,
    pub stdout: String,
    pub stderr: String,
}

impl Ended {
    pub(in crate::files) fn success(&self) -> bool {
        self.status.is_some_and(|status| status.success())
    }
}

/// Runs `command` for `limit` at most. It is stopped then, with all it started.
pub(in crate::files) fn run(command: &mut Command, limit: Duration) -> Result<Ended> {
    let started = Instant::now();
    let mut child = start(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    let tree = go(&mut child)?;
    let (stdout, stderr) = (Heard::from(child.stdout.take()), Heard::from(child.stderr.take()));
    let status = loop {
        match child.try_wait() {
            Ok(None) if started.elapsed() < limit => std::thread::sleep(POLL),
            Ok(Some(status)) => {
                tree.end_after_reap();
                break Ok(Some(status));
            }
            unended => {
                tree.end();
                let _ = child.kill();
                let _ = child.wait();
                break unended;
            }
        }
    };
    let drained = Instant::now() + DRAINS_FOR;
    let (stdout, stderr) = (stdout.until(drained), stderr.until(drained));
    Ok(Ended { status: status.context("could not wait for it to end")?, stdout, stderr })
}

/// Starts `command` with what it starts kept together. On Windows, where that takes a moment after it
/// was started, it runs nothing until it is told to [`go`].
fn start(command: &mut Command) -> io::Result<Child> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW | CREATE_SUSPENDED);
    command.spawn()
}

/// Has a program go on that was started, and hands over what stops it with all it starts. One that
/// could not be stopped so never runs.
fn go(child: &mut Child) -> Result<Tree> {
    let going = Tree::of(Some(child.id()))
        .context("what it starts could not be kept together with it")
        .and_then(|tree| wake(child.id()).context("it could not be woken").map(|()| tree));
    if going.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    going
}

#[cfg(not(windows))]
fn wake(_: u32) -> io::Result<()> {
    Ok(())
}

/// Wakes what was started asleep: its only thread, which Windows tells no other way.
#[cfg(windows)]
fn wake(process: u32) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
            },
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };
    let owned = |handle: HANDLE| {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Windows has just handed it over, and nothing else closes it.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    };
    // SAFETY: each handle is open while it is used, and `thread` says how much room it has.
    unsafe {
        let all = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
        let mut thread = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(all.as_raw_handle(), &raw mut thread) != 0;
        let mut woken = false;
        while more {
            if thread.th32OwnerProcessID == process {
                let asleep = owned(OpenThread(THREAD_SUSPEND_RESUME, 0, thread.th32ThreadID))?;
                if ResumeThread(asleep.as_raw_handle()) == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                woken = true;
            }
            more = Thread32Next(all.as_raw_handle(), &raw mut thread) != 0;
        }
        woken.then_some(()).ok_or_else(|| io::Error::other("it has no thread"))
    }
}

/// What a program has printed, read from beside so that it is never held up.
struct Heard(Arc<(Mutex<Printed>, Condvar)>);

#[derive(Default)]
struct Printed {
    text: Vec<u8>,
    all: bool,
}

impl Heard {
    fn from(pipe: Option<impl Read + Send + 'static>) -> Self {
        let heard = Arc::new((Mutex::new(Printed::default()), Condvar::new()));
        let told = heard.clone();
        std::thread::spawn(move || {
            let mut piece = [0_u8; 8 * 1024];
            let mut pipe = pipe;
            while let Some(read) = pipe.as_mut().and_then(|pipe| pipe.read(&mut piece).ok()).filter(|read| *read > 0) {
                let mut printed = told.0.lock().unwrap_or_else(PoisonError::into_inner);
                let room = KEPT.saturating_sub(printed.text.len());
                printed.text.extend_from_slice(&piece[..read.min(room)]);
            }
            told.0.lock().unwrap_or_else(PoisonError::into_inner).all = true;
            told.1.notify_all();
        });
        Self(heard)
    }

    /// All of it, or as much as came by `deadline`.
    fn until(self, deadline: Instant) -> String {
        let (printed, told) = &*self.0;
        let left = deadline.saturating_duration_since(Instant::now());
        let printed = printed.lock().unwrap_or_else(PoisonError::into_inner);
        let (printed, _) =
            told.wait_timeout_while(printed, left, |printed| !printed.all).unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&printed.text).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let (shell, told) = if cfg!(windows) { ("cmd", "/C") } else { ("sh", "-c") };
        let mut command = Command::new(shell);
        command.args([told, script]);
        command
    }

    #[test]
    fn a_program_is_stopped_once_its_time_is_up_and_what_it_printed_is_kept() {
        let waits = if cfg!(windows) { "echo begun& ping -n 30 127.0.0.1 >nul" } else { "echo begun; sleep 30" };
        let began = Instant::now();
        let ended = run(&mut shell(waits), Duration::from_millis(600)).unwrap();
        assert!(ended.status.is_none() && !ended.success());
        assert_eq!(ended.stdout.trim(), "begun");
        assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    }

    /// A program that starts another at once, which has `held` open for as long as it runs.
    #[cfg(windows)]
    fn starts_another(held: &std::path::Path) -> Command {
        let waits = "ping -n 60 127.0.0.1";
        let mut command = shell(&format!("start /b {waits} >{} & {waits} >nul", held.display()));
        command.stdin(Stdio::null());
        command
    }

    /// Whether nothing has the file at `held` open any more, soon.
    #[cfg(windows)]
    fn is_let_go(held: &std::path::Path) -> bool {
        (0..100).any(|_| {
            std::thread::sleep(POLL);
            std::fs::remove_file(held).is_ok()
        })
    }

    #[cfg(windows)]
    #[test]
    fn a_program_starts_nothing_before_it_is_kept_together_with_what_it_starts() {
        let held = std::env::temp_dir().join(format!("icebow-within-held-{}", std::process::id()));
        let mut child = start(&mut starts_another(&held)).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(!held.exists(), "it runs nothing yet");
        let tree = go(&mut child).unwrap();
        assert!((0..500).any(|_| {
            std::thread::sleep(POLL);
            held.exists()
        }));
        tree.end();
        child.wait().unwrap();
        assert!(is_let_go(&held), "what it started is stopped with it");
    }

    #[cfg(windows)]
    #[test]
    fn what_a_program_started_at_once_is_stopped_with_it_as_its_time_is_up() {
        let held = std::env::temp_dir().join(format!("icebow-within-late-{}", std::process::id()));
        let ended = run(&mut starts_another(&held), Duration::from_secs(2)).unwrap();
        assert!(ended.status.is_none());
        assert!(held.exists() && is_let_go(&held));
    }

    #[test]
    fn a_program_that_prints_more_than_is_kept_still_ends() {
        let (folder, name) = (std::env::temp_dir(), format!("icebow-within-{}", std::process::id()));
        std::fs::write(folder.join(&name), "tide\n".repeat(60_000)).unwrap();
        let prints = if cfg!(windows) { format!("type {name}") } else { format!("cat {name}") };
        let ended = run(shell(&prints).current_dir(&folder), Duration::from_secs(60)).unwrap();
        assert!(ended.success(), "{}", ended.stderr);
        assert_eq!(ended.stdout.len(), KEPT);
        let _ = std::fs::remove_file(folder.join(name));
    }
}
