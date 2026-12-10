use std::{
    ffi::{OsStr, OsString},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

#[cfg(unix)]
const SHELL_ANSWERS: Duration = Duration::from_secs(5);
const SERVE_READY_WAIT: Duration = Duration::from_secs(8);
const SERVE_READY_POLL: Duration = Duration::from_millis(40);

const LOG: &str = "host.log";
const PID: &str = "altond.pid";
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

pub fn write_pid(home: &Path) {
    let _ = std::fs::create_dir_all(home);
    let _ = std::fs::write(home.join(PID), std::process::id().to_string());
}

pub fn remove_pid(home: &Path) {
    let _ = std::fs::remove_file(home.join(PID));
}

#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn start() -> Result<String> {
    let home = alton_link::home();
    let running = alton_link::reach_locally(&home).is_ok();
    let program = std::env::current_exe().context("altond could not find its own program")?;
    let path = login_path();
    #[cfg(target_os = "macos")]
    if as_service() {
        return launchd::keep(&program, &home, &path, running);
    }
    if running {
        return Ok("Alton's host is already running.".to_owned());
    }
    let started = detached(&program, &home, &path)?;
    let process = wait_until_serving(started, &home)?;
    Ok(format!("Started Alton's host (process {process})."))
}

pub fn stop() -> Result<String> {
    let home = alton_link::home();
    #[cfg(target_os = "macos")]
    if as_service() {
        launchd::stop()?;
    }
    let pid = std::fs::read_to_string(home.join(PID))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .filter(|&pid| pid > 0 && pid != std::process::id());
    if let Some(pid) = pid {
        terminate_pid(pid);
    }
    remove_pid(&home);
    Ok("Stopped Alton's host.".to_owned())
}

#[cfg(unix)]
fn terminate_pid(pid: u32) {
    let Ok(comm) = Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output() else { return };
    let name = String::from_utf8_lossy(&comm.stdout);
    if !name.to_ascii_lowercase().contains("altond") {
        return;
    }
    let _ = Command::new("/bin/kill").args(["-TERM", &pid.to_string()]).output();
}

#[cfg(windows)]
fn terminate_pid(pid: u32) {
    let mut check = Command::new("tasklist");
    check.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
    std::os::windows::process::CommandExt::creation_flags(&mut check, CREATE_NO_WINDOW);
    if let Ok(out) = check.output()
        && !String::from_utf8_lossy(&out.stdout).to_ascii_lowercase().contains("altond")
    {
        return;
    }
    let mut cmd = Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/F"]);
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    let _ = cmd.output();
}

#[cfg(not(any(unix, windows)))]
fn terminate_pid(_pid: u32) {}

#[cfg(target_os = "macos")]
fn as_service() -> bool {
    !cfg!(debug_assertions) && std::env::var_os("ALTON_HOME").is_none()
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

fn last_host_log_error(log_path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(log_path).ok()?;
    text.lines().rev().map(str::trim).filter(|line| !line.is_empty()).find_map(|line| {
        let msg = line.split_once("altond: ").map_or(line, |(_, rest)| rest).trim();
        (!msg.is_empty() && !msg.starts_with("serving from ")).then(|| msg.to_owned())
    })
}

fn wait_until_serving(mut started: Child, home: &Path) -> Result<u32> {
    let pid = started.id();
    let deadline = Instant::now() + SERVE_READY_WAIT;
    while Instant::now() < deadline {
        if alton_link::reach_locally(home).is_ok() {
            return Ok(pid);
        }
        if let Ok(Some(status)) = started.try_wait() {
            if alton_link::reach_locally(home).is_ok() {
                return Ok(pid);
            }
            if let Some(why) = last_host_log_error(&home.join(LOG)) {
                bail!("{why}");
            }
            bail!("Alton's host stopped right after starting ({status}).");
        }
        std::thread::sleep(SERVE_READY_POLL);
    }
    Ok(pid)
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
    use std::io::Read;
    const MARK: &str = "__ALTON_PATH__";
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

    const LABEL: &str = "app.capyvibe.alton.host";

    const TRIES: u32 = 30;

    pub(super) fn keep(program: &Path, home: &Path, path: &OsStr, running: bool) -> Result<String> {
        let file = agent_file()?;
        let wanted = definition(program, home, path);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(wanted.as_str()) {
            std::fs::create_dir_all(file.parent().context("an agent's file is in a folder")?)?;
            std::fs::write(&file, &wanted).with_context(|| format!("could not write {}", file.display()))?;
        }
        if running {
            return Ok("Alton's host is already running. It starts again at each login.".to_owned());
        }
        std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
        let domain = format!("gui/{}", user_id()?);
        let _ = launchctl(&["bootout", &format!("{domain}/{LABEL}")]);
        let file = file.to_string_lossy();
        let mut tried = 1;
        while let Err(why) = launchctl(&["bootstrap", &domain, &file]) {
            if tried == TRIES {
                bail!("macOS would not start Alton's host: {why}")
            }
            tried += 1;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok("Alton's host is running, and starts again at each login.".to_owned())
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
        let program = Path::new("/Applications/Alton & Co.app/Contents/MacOS/altond");
        let said =
            launchd::definition(program, Path::new("/Users/ada/.alton"), OsStr::new("/opt/homebrew/bin:/usr/bin"));
        assert!(said.contains("<string>/Applications/Alton &amp; Co.app/Contents/MacOS/altond</string>"));
        assert!(said.contains("<string>serve</string>"));
        assert!(said.contains("<key>PATH</key>\n\t\t<string>/opt/homebrew/bin:/usr/bin</string>"));
        assert!(said.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert!(said.contains("<string>/Users/ada/.alton/host.log</string>"));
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
    fn extracts_last_meaningful_error_from_host_log() {
        let log = std::env::temp_dir().join(format!("alton-host-log-test-{}", std::process::id()));
        std::fs::write(
            &log,
            "2026-12-07T08:40:00Z altond: serving from C:\\Users\\Rocky\\.alton\n\
             2026-12-07T08:40:01Z altond: could not open C:\\Users\\Rocky\\.alton\\state.sqlite: database is locked\n",
        )
        .unwrap();
        assert_eq!(
            last_host_log_error(&log).as_deref(),
            Some("could not open C:\\Users\\Rocky\\.alton\\state.sqlite: database is locked")
        );
        let _ = std::fs::remove_file(&log);
    }
}
