#[cfg(windows)]
mod login_item;

use std::{
    ffi::{OsStr, OsString},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};

#[cfg(unix)]
const SHELL_ANSWERS: Duration = Duration::from_secs(5);
const PROBE_WAIT: Duration = Duration::from_millis(800);
const UNRESPONSIVE_GRACE: Duration = Duration::from_secs(4);
const STOP_GRACE: Duration = Duration::from_secs(5);
const KILL_EXIT_WAIT: Duration = Duration::from_secs(2);
const LOCK_RELEASE_WAIT: Duration = Duration::from_secs(2);
const SERVE_READY_WAIT: Duration = Duration::from_secs(10);
const SERVE_READY_POLL: Duration = Duration::from_millis(50);

const LOG: &str = "host.log";
const PID: &str = "icebowd.pid";
/// macOS launchd defaults to a 256-FD soft limit; raise it so concurrent sessions and git
/// subprocesses do not hit `EMFILE`.
#[cfg(unix)]
const OPEN_FILES: u64 = 4096;

/// Raises the process soft open-file limit to at least `OPEN_FILES` (capped at the hard limit).
pub(crate) fn raise_open_file_limit() {
    #[cfg(unix)]
    {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid mutable `rlimit` pointer.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
            return;
        }
        let target = (OPEN_FILES as libc::rlim_t).min(limit.rlim_max);
        if limit.rlim_cur < target {
            limit.rlim_cur = target;
            // SAFETY: `limit` holds a valid `rlim_cur <= rlim_max`.
            unsafe {
                libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
            }
        }
    }
}

/// RAII guard for `<home>/icebowd.pid` that only removes the file on drop if it still names this
/// process's PID, preventing a shutting-down host from deleting a newer host's PID file.
pub struct PidGuard {
    home: PathBuf,
    pid: u32,
}

impl PidGuard {
    pub fn write(home: &Path) -> Self {
        let pid = std::process::id();
        let _ = std::fs::create_dir_all(home);
        let _ = std::fs::write(home.join(PID), pid.to_string());
        Self { home: home.to_path_buf(), pid }
    }
}

impl Drop for PidGuard {
    fn drop(&mut self) {
        remove_pid_if_matches(&self.home, self.pid);
    }
}

fn read_pid(home: &Path) -> Option<u32> {
    std::fs::read_to_string(home.join(PID)).ok().and_then(|raw| raw.trim().parse::<u32>().ok()).filter(|&pid| pid > 0)
}

fn remove_pid_if_matches(home: &Path, expected: u32) {
    if read_pid(home) == Some(expected) {
        let _ = std::fs::remove_file(home.join(PID));
    }
}

fn host_log_len(home: &Path) -> u64 {
    std::fs::metadata(home.join(LOG)).map_or(0, |meta| meta.len())
}

fn append_host_log(home: &Path, message: &str) {
    let _ = std::fs::create_dir_all(home);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(home.join(LOG)) {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let _ = writeln!(file, "{} icebowd: {message}", crate::time::utc_timestamp(secs));
    }
}

fn wait_for_lock_release(home: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !icebow_link::LocalLock::is_held(home) {
            return true;
        }
        std::thread::sleep(SERVE_READY_POLL);
    }
    !icebow_link::LocalLock::is_held(home)
}

#[cfg(target_os = "macos")]
fn wait_for_alive(home: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let probe_timeout = remaining.min(Duration::from_millis(500)).max(Duration::from_millis(50));
        if icebow_link::probe_local_host(home, probe_timeout) == icebow_link::LocalHostState::Alive {
            return true;
        }
        std::thread::sleep(SERVE_READY_POLL);
    }
    icebow_link::probe_local_host(home, PROBE_WAIT) == icebow_link::LocalHostState::Alive
}

fn replace_unresponsive_host(home: &Path) {
    let pid = read_pid(home).filter(|&pid| pid != std::process::id());
    let detail = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
    append_host_log(home, &format!("replacing unresponsive Icebow host{detail}"));
    #[cfg(target_os = "macos")]
    if as_service() {
        launchd::bootout();
    }
    if let Some(pid) = pid {
        terminate_and_wait(pid, home, Duration::from_secs(3));
        remove_pid_if_matches(home, pid);
    } else {
        wait_for_lock_release(home, LOCK_RELEASE_WAIT);
    }
}

#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn start() -> Result<String> {
    let home = icebow_link::home();
    let mut state = icebow_link::probe_local_host(&home, PROBE_WAIT);

    if state == icebow_link::LocalHostState::Unresponsive {
        // The host may be in the middle of starting up or shutting down cleanly; wait briefly
        // before deciding it is wedged and replacing it.
        let deadline = Instant::now() + UNRESPONSIVE_GRACE;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(150));
            state = icebow_link::probe_local_host(&home, PROBE_WAIT);
            if state != icebow_link::LocalHostState::Unresponsive {
                break;
            }
        }
        if state == icebow_link::LocalHostState::Unresponsive {
            replace_unresponsive_host(&home);
        }
    }

    if state == icebow_link::LocalHostState::Alive {
        #[cfg(target_os = "macos")]
        if as_service() {
            let program = std::env::current_exe().context("icebowd could not find its own program")?;
            let path = login_path();
            return launchd::keep(&program, &home, &path, true);
        }
        #[cfg(windows)]
        if as_service() && login_item::keep(&std::env::current_exe()?) {
            return Ok("Icebow's host is already running. It starts again each time you sign in.".to_owned());
        }
        return Ok("Icebow's host is already running.".to_owned());
    }

    let program = std::env::current_exe().context("icebowd could not find its own program")?;
    let path = login_path();
    #[cfg(target_os = "macos")]
    if as_service() {
        match launchd::keep(&program, &home, &path, false) {
            Ok(msg) => return Ok(msg),
            Err(why) => {
                append_host_log(
                    &home,
                    &format!("launchd could not start Icebow's host ({why:#}); falling back to detached start"),
                );
            }
        }
    }
    let log_offset = host_log_len(&home);
    let started = detached(&program, &home, &path)?;
    let process = wait_until_serving(started, &home, log_offset)?;
    #[cfg(windows)]
    if as_service() && login_item::keep(&program) {
        return Ok(format!("Started Icebow's host (process {process}). It starts again each time you sign in."));
    }
    Ok(format!("Started Icebow's host (process {process})."))
}

pub fn stop() -> Result<String> {
    let home = icebow_link::home();
    #[cfg(target_os = "macos")]
    if as_service() {
        launchd::stop()?;
    }
    #[cfg(windows)]
    if as_service() {
        login_item::remove();
    }
    let pid = read_pid(&home).filter(|&pid| pid != std::process::id());
    if let Some(pid) = pid {
        terminate_and_wait(pid, &home, STOP_GRACE);
        remove_pid_if_matches(&home, pid);
    } else {
        wait_for_lock_release(&home, LOCK_RELEASE_WAIT);
    }
    Ok("Stopped Icebow's host.".to_owned())
}

#[cfg(unix)]
fn is_icebowd_pid(pid: u32) -> bool {
    let Ok(comm) = Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output() else {
        return false;
    };
    comm.status.success() && String::from_utf8_lossy(&comm.stdout).to_ascii_lowercase().contains("icebowd")
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else { return false };
    if raw <= 1 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` only checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(raw, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
fn terminate_and_wait(pid: u32, home: &Path, grace: Duration) {
    let Ok(raw) = i32::try_from(pid) else { return };
    if raw <= 1 || !is_icebowd_pid(pid) {
        return;
    }
    // SAFETY: `raw > 1` and verified via `ps` to belong to `icebowd`.
    let _ = unsafe { libc::kill(raw, libc::SIGTERM) };
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if !pid_alive(pid) || !is_icebowd_pid(pid) {
            let _ = wait_for_lock_release(home, LOCK_RELEASE_WAIT);
            return;
        }
        std::thread::sleep(SERVE_READY_POLL);
    }
    if is_icebowd_pid(pid) {
        // SAFETY: `raw > 1` and still verified via `ps` to belong to `icebowd`.
        let _ = unsafe { libc::kill(raw, libc::SIGKILL) };
        let kill_deadline = Instant::now() + KILL_EXIT_WAIT;
        while Instant::now() < kill_deadline {
            if !pid_alive(pid) {
                break;
            }
            std::thread::sleep(SERVE_READY_POLL);
        }
    }
    let _ = wait_for_lock_release(home, LOCK_RELEASE_WAIT);
}

#[cfg(windows)]
fn is_icebowd_pid(pid: u32) -> bool {
    let mut check = Command::new("tasklist");
    check.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
    std::os::windows::process::CommandExt::creation_flags(&mut check, CREATE_NO_WINDOW);
    let Ok(out) = check.output() else { return false };
    out.status.success() && String::from_utf8_lossy(&out.stdout).to_ascii_lowercase().contains("icebowd")
}

#[cfg(windows)]
fn terminate_and_wait(pid: u32, home: &Path, _grace: Duration) {
    if !is_icebowd_pid(pid) {
        return;
    }
    let mut cmd = Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/F"]);
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    let _ = cmd.output();
    let deadline = Instant::now() + KILL_EXIT_WAIT;
    while Instant::now() < deadline {
        if !is_icebowd_pid(pid) {
            break;
        }
        std::thread::sleep(SERVE_READY_POLL);
    }
    let _ = wait_for_lock_release(home, LOCK_RELEASE_WAIT);
}

#[cfg(not(any(unix, windows)))]
fn terminate_and_wait(_pid: u32, _home: &Path, _grace: Duration) {}

/// Whether the system keeps this host running for the person: a released one, in its usual home.
#[cfg(any(target_os = "macos", windows))]
fn as_service() -> bool {
    !cfg!(debug_assertions) && std::env::var_os("ICEBOW_HOME").is_none()
}

fn detached(program: &Path, home: &Path, path: &OsStr) -> Result<Child> {
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(home.join(LOG))?;
    let mut host = Command::new(program);
    host.arg("serve").env("PATH", path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut host, 0);
    #[cfg(windows)]
    {
        std::os::windows::process::CommandExt::creation_flags(&mut host, CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        keep_own_handles();
    }
    host.spawn().with_context(|| format!("could not start {}", program.display()))
}

fn is_benign_host_log_line(msg: &str) -> bool {
    msg.starts_with("serving from ")
        || msg.starts_with("link listening with ")
        || msg.starts_with("link port changed ")
        || msg.starts_with("peer link to ")
        || msg.starts_with("updated reach on ")
        || msg.starts_with("auto-updated built-in plugin ")
        || msg.starts_with("retired removed built-in plugin ")
        || msg.starts_with("replacing unresponsive Icebow host")
        || msg.starts_with("note: run with `RUST_BACKTRACE=1`")
        || msg.starts_with("note: run with RUST_BACKTRACE=1")
}

fn last_host_log_error_since(log_path: &Path, offset: u64) -> Option<String> {
    let mut file = std::fs::File::open(log_path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = if offset <= len { offset } else { 0 };
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    for (idx, line) in lines.iter().enumerate().rev() {
        let msg = line.split_once("icebowd: ").map_or(*line, |(_, rest)| rest).trim();
        if msg.is_empty() || is_benign_host_log_line(msg) {
            continue;
        }
        if idx > 0 && lines[idx - 1].starts_with("thread '") && lines[idx - 1].contains("panicked at ") {
            return Some(format!("{} {msg}", lines[idx - 1]));
        }
        return Some(msg.to_owned());
    }
    None
}

fn wait_until_serving(started: Child, home: &Path, log_offset: u64) -> Result<u32> {
    wait_until_serving_for(started, home, log_offset, SERVE_READY_WAIT)
}

fn wait_until_serving_for(mut started: Child, home: &Path, log_offset: u64, wait: Duration) -> Result<u32> {
    let pid = started.id();
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let probe_timeout = remaining.min(Duration::from_millis(500)).max(Duration::from_millis(50));
        if icebow_link::probe_local_host(home, probe_timeout) == icebow_link::LocalHostState::Alive {
            return Ok(pid);
        }
        if let Ok(Some(status)) = started.try_wait() {
            if icebow_link::probe_local_host(home, PROBE_WAIT) == icebow_link::LocalHostState::Alive {
                return Ok(pid);
            }
            if let Some(why) = last_host_log_error_since(&home.join(LOG), log_offset) {
                bail!("{why}");
            }
            bail!("Icebow's host stopped right after starting ({status}).");
        }
        std::thread::sleep(SERVE_READY_POLL);
    }
    if icebow_link::probe_local_host(home, PROBE_WAIT.min(wait.max(Duration::from_millis(100))))
        == icebow_link::LocalHostState::Alive
    {
        return Ok(pid);
    }
    if let Some(why) = last_host_log_error_since(&home.join(LOG), log_offset) {
        bail!("{why}");
    }
    bail!("Icebow's host did not become ready within {} seconds.", wait.as_secs().max(1))
}

#[cfg(windows)]
fn keep_own_handles() {
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    let own = [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()];
    for handle in own {
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

fn login_path() -> OsString {
    let own = std::env::var_os("PATH").unwrap_or_default();
    merged(&shell_path().unwrap_or_default(), &own)
}

fn merged(first: &OsStr, then: &OsStr) -> OsString {
    let mut folders = Vec::new();
    for folder in std::env::split_paths(first).chain(std::env::split_paths(then)) {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| then.to_owned())
}

#[cfg(unix)]
fn shell_path() -> Option<OsString> {
    const MARK: &str = "__ICEBOW_PATH__";
    let shell = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let mut cmd = Command::new(shell);
    cmd.args(["-l", "-c", &format!("echo {MARK}; printenv PATH; echo {MARK}")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut shell = cmd.spawn().ok()?;
    let pid = shell.id();
    let mut out = shell.stdout.take()?;
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.read_to_string(&mut text);
        let _ = said.send(text);
    });
    let text = heard.recv_timeout(SHELL_ANSWERS);
    if let Ok(pgid) = i32::try_from(pid)
        && pgid > 1
    {
        unsafe {
            let _ = libc::kill(-pgid, libc::SIGKILL);
        }
    }
    let _ = shell.kill();
    let _ = shell.wait();
    let path = text.ok()?.split(MARK).nth(1)?.trim().to_owned();
    (!path.is_empty()).then(|| path.into())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_reg_path_value(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed
            .strip_prefix("Path")
            .or_else(|| trimmed.strip_prefix("PATH"))
            .or_else(|| trimmed.strip_prefix("path"))
        else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let rest = rest.trim_start();
        let Some(val) = rest
            .strip_prefix("REG_EXPAND_SZ")
            .or_else(|| rest.strip_prefix("REG_SZ"))
            .filter(|after| after.is_empty() || after.starts_with(char::is_whitespace))
        else {
            continue;
        };
        let value = val.trim();
        if !value.is_empty() {
            return Some(value.to_owned());
        }
    }
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn expand_windows_env_vars(raw: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let mut var = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '%' {
                    closed = true;
                    break;
                }
                var.push(next);
            }
            if closed && !var.is_empty() {
                if let Some(val) = lookup(&var) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(&var);
                    out.push('%');
                }
            } else {
                out.push('%');
                out.push_str(&var);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(windows)]
fn shell_path() -> Option<OsString> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let query = |key: &str| -> Option<String> {
        let mut cmd = Command::new("reg");
        cmd.args(["query", key, "/v", "Path"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let output = cmd.output().ok().filter(|o| o.status.success())?;
        let raw = parse_reg_path_value(&String::from_utf8_lossy(&output.stdout))?;
        Some(expand_windows_env_vars(&raw, |name| std::env::var(name).ok()))
    };
    let mut parts = Vec::new();
    if let Some(user) = query(r"HKCU\Environment") {
        parts.push(user);
    }
    if let Some(machine) = query(r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment") {
        parts.push(machine);
    }
    (!parts.is_empty()).then(|| OsString::from(parts.join(";")))
}

#[cfg(not(any(unix, windows)))]
fn shell_path() -> Option<OsString> {
    None
}

#[cfg(target_os = "macos")]
mod launchd {
    use std::{
        ffi::OsStr,
        path::{Path, PathBuf},
        process::Command,
        time::Duration,
    };

    use anyhow::{Context, Result, bail};

    const LABEL: &str = "dev.icebow.app.host";

    const TRIES: u32 = 30;

    pub(super) fn bootout() {
        if let Ok(uid) = user_id() {
            let _ = launchctl(&["bootout", &format!("gui/{uid}/{LABEL}")]);
        }
    }

    pub(super) fn keep(program: &Path, home: &Path, path: &OsStr, running: bool) -> Result<String> {
        let file = agent_file()?;
        let wanted = definition(program, home, path);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(wanted.as_str()) {
            std::fs::create_dir_all(file.parent().context("an agent's file is in a folder")?)?;
            std::fs::write(&file, &wanted).with_context(|| format!("could not write {}", file.display()))?;
        }
        if running {
            return Ok("Icebow's host is already running. It starts again at each login.".to_owned());
        }
        std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
        let domain = format!("gui/{}", user_id()?);
        let service = format!("{domain}/{LABEL}");
        let log_offset = super::host_log_len(home);
        let _ = launchctl(&["bootout", &service]);
        let _ = super::wait_for_lock_release(home, super::LOCK_RELEASE_WAIT);
        let _ = launchctl(&["enable", &service]);
        let file = file.to_string_lossy();
        let mut tried = 1;
        while let Err(why) = launchctl(&["bootstrap", &domain, &file]) {
            if tried == TRIES {
                bail!("macOS would not start Icebow's host: {why}")
            }
            tried += 1;
            std::thread::sleep(Duration::from_millis(100));
        }
        if !super::wait_for_alive(home, super::SERVE_READY_WAIT) {
            if let Some(why) = super::last_host_log_error_since(&home.join(super::LOG), log_offset) {
                bail!("{why}");
            }
            bail!(
                "macOS started Icebow's host, but it did not become ready within {} seconds.",
                super::SERVE_READY_WAIT.as_secs()
            );
        }
        Ok("Icebow's host is running, and starts again at each login.".to_owned())
    }

    pub(super) fn stop() -> Result<()> {
        let domain = format!("gui/{}", user_id()?);
        let _ = launchctl(&["bootout", &format!("{domain}/{LABEL}")]);
        if let Ok(file) = agent_file()
            && file.is_file()
        {
            let _ = std::fs::remove_file(&file);
        }
        Ok(())
    }

    fn agent_file() -> Result<PathBuf> {
        let user = std::env::var_os("HOME").context("there is no home folder to keep a login item in")?;
        Ok(PathBuf::from(user).join("Library").join("LaunchAgents").join(format!("{LABEL}.plist")))
    }

    pub(super) fn definition(program: &Path, home: &Path, path: &OsStr) -> String {
        let text = |value: &OsStr| escaped(&value.to_string_lossy());
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
		<string>serve</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<key>PATH</key>
		<string>{path}</string>
	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>StandardErrorPath</key>
	<string>{log}</string>
	<key>SoftResourceLimits</key>
	<dict>
		<key>NumberOfFiles</key>
		<integer>{open_files}</integer>
	</dict>
</dict>
</plist>
"#,
            program = text(program.as_os_str()),
            path = text(path),
            log = text(home.join(super::LOG).as_os_str()),
            open_files = super::OPEN_FILES,
        )
    }

    fn escaped(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '\t' | '\n' | '\r' => out.push(c),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    fn user_id() -> Result<String> {
        let told = Command::new("/usr/bin/id").arg("-u").output().context("could not ask who this user is")?;
        let id = String::from_utf8_lossy(&told.stdout).trim().to_owned();
        if !told.status.success() || id.is_empty() {
            bail!("could not tell who this user is");
        }
        Ok(id)
    }

    fn launchctl(arguments: &[&str]) -> Result<(), String> {
        let told = Command::new("/bin/launchctl").args(arguments).output().map_err(|why| why.to_string())?;
        if told.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&told.stderr);
        Err(said.lines().find(|line| !line.trim().is_empty()).unwrap_or("it gave no reason").trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shells_folders_come_first_and_each_once() {
        let joined = |folders: &[&str]| std::env::join_paths(folders).unwrap();
        let theirs = joined(&["/opt/homebrew/bin", "/usr/bin", "/opt/homebrew/bin"]);
        let own = joined(&["/usr/bin", "/bin", ""]);
        assert_eq!(merged(&theirs, &own), joined(&["/opt/homebrew/bin", "/usr/bin", "/bin"]));
        assert_eq!(merged(OsStr::new(""), &own), joined(&["/usr/bin", "/bin"]));
    }

    #[test]
    fn windows_registry_path_parses_and_expands_placeholders() {
        let sample = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %LOCALAPPDATA%\\Programs\\GitHub CLI;%USERPROFILE%\\scoop\\shims\r\n\r\n";
        let parsed = parse_reg_path_value(sample).expect("parsed REG_EXPAND_SZ Path");
        let expanded = expand_windows_env_vars(&parsed, |var| match var {
            "LOCALAPPDATA" => Some(r"C:\Users\Rocky\AppData\Local".into()),
            "USERPROFILE" => Some(r"C:\Users\Rocky".into()),
            _ => None,
        });
        assert_eq!(expanded, r"C:\Users\Rocky\AppData\Local\Programs\GitHub CLI;C:\Users\Rocky\scoop\shims");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_login_item_serves_with_the_persons_path_and_comes_back_after_a_crash() {
        let program = Path::new("/Applications/Icebow & Co.app/Contents/MacOS/icebowd");
        let said =
            launchd::definition(program, Path::new("/Users/ada/.icebow"), OsStr::new("/opt/homebrew/bin:/usr/bin"));
        assert!(said.contains("<string>/Applications/Icebow &amp; Co.app/Contents/MacOS/icebowd</string>"));
        assert!(said.contains("<string>serve</string>"));
        assert!(said.contains("<key>PATH</key>\n\t\t<string>/opt/homebrew/bin:/usr/bin</string>"));
        assert!(said.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert!(said.contains("<string>/Users/ada/.icebow/host.log</string>"));
        assert!(said.contains("<key>SoftResourceLimits</key>"));
        assert!(said.contains("<key>NumberOfFiles</key>\n\t\t<integer>4096</integer>"));
    }

    #[cfg(unix)]
    #[test]
    fn raising_open_file_limit_reaches_target_or_hard_limit() {
        raise_open_file_limit();
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid mutable `rlimit` pointer.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
        let expected = (OPEN_FILES as libc::rlim_t).min(limit.rlim_max);
        assert!(limit.rlim_cur >= expected);
    }

    #[test]
    fn extracts_last_meaningful_error_from_host_log_since_offset() {
        let log = std::env::temp_dir().join(format!("icebow-host-log-test-{}", std::process::id()));
        let historical = "2026-12-07T08:00:00Z icebowd: old error from yesterday\n";
        std::fs::write(&log, historical).unwrap();
        let offset = historical.len() as u64;
        assert_eq!(last_host_log_error_since(&log, offset), None);

        let appended = "2026-12-07T08:40:00Z icebowd: serving from C:\\Users\\Rocky\\.icebow\n\
             2026-12-07T08:40:01Z icebowd: could not open C:\\Users\\Rocky\\.icebow\\state.sqlite: database is locked\n\
             2026-12-07T08:40:02Z icebowd: link listening with public\n";
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        file.write_all(appended.as_bytes()).unwrap();
        assert_eq!(
            last_host_log_error_since(&log, offset).as_deref(),
            Some("could not open C:\\Users\\Rocky\\.icebow\\state.sqlite: database is locked")
        );

        let panic_offset = std::fs::metadata(&log).unwrap().len();
        file.write_all(
            b"thread 'main' panicked at crates/icebowd/src/main.rs:10:5:\n\
              boom\n\
              note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n",
        )
        .unwrap();
        assert_eq!(
            last_host_log_error_since(&log, panic_offset).as_deref(),
            Some("thread 'main' panicked at crates/icebowd/src/main.rs:10:5: boom")
        );
        let _ = std::fs::remove_file(&log);
    }

    #[test]
    fn pid_guard_removes_own_pid_and_preserves_newer_pid() {
        let home = std::env::temp_dir().join(format!("icebow-pid-guard-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let guard = PidGuard::write(&home);
        assert_eq!(read_pid(&home), Some(std::process::id()));
        drop(guard);
        assert_eq!(read_pid(&home), None);

        let guard = PidGuard::write(&home);
        let other_pid = std::process::id().wrapping_add(1).max(2);
        std::fs::write(home.join(PID), other_pid.to_string()).unwrap();
        drop(guard);
        assert_eq!(read_pid(&home), Some(other_pid), "PidGuard must not delete a newer host's PID file");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn wait_until_serving_errors_on_timeout_and_dead_child() {
        let home = std::env::temp_dir().join(format!("icebow-wait-serve-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();

        let dying = Command::new("/usr/bin/false").spawn().unwrap();
        let err = wait_until_serving_for(dying, &home, 0, Duration::from_secs(1)).unwrap_err();
        assert!(err.to_string().contains("stopped right after starting"), "unexpected error: {err:#}");

        let sleeping = Command::new("/bin/sleep").arg("5").spawn().unwrap();
        let sleep_pid = sleeping.id();
        let err = wait_until_serving_for(sleeping, &home, 0, Duration::from_millis(250)).unwrap_err();
        assert!(err.to_string().contains("did not become ready"), "unexpected error: {err:#}");
        if let Ok(raw) = i32::try_from(sleep_pid) {
            unsafe {
                let _ = libc::kill(raw, libc::SIGKILL);
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
