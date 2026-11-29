//! Keeping the host running on this machine with no terminal: `ternd start`, which Tern's app
//! runs when it finds no host (docs/architecture.md, "Daemon lifecycle").
//!
//! On a Mac the host becomes a launchd agent of the person's own: started now, again at each
//! login, and again if it ends badly. A host built for development, or kept in a folder other
//! than the person's own (`TERN_HOME`: a test's, or a second host's), is never made one, so that
//! nothing in a checkout or a test starts at every login: it is a process of its own, started
//! now, that outlives whoever asked. So is a host on a system Tern has no service for yet.
//!
//! Either way the host is given the person's PATH as their own shell makes it. A program the
//! system started, rather than a terminal, has only the system's, and would find no agent.

use std::{
    ffi::{OsStr, OsString},
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

/// How long the person's shell has to say what their PATH is. Windows has no such shell.
#[cfg(unix)]
const SHELL_ANSWERS: std::time::Duration = std::time::Duration::from_secs(5);

/// Where a host started here writes what it says: in its folder, beside its store.
const LOG: &str = "host.log";

/// Windows' flags for a process: in a group of its own, and with a console but no window.
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Keeps the host on this machine running, and says how in a sentence for a person. A host that
/// already answers is left as it is.
pub fn start() -> Result<String> {
    let home = tern_link::home();
    let running = tern_link::reach_locally(&home).is_ok();
    let program = std::env::current_exe().context("ternd could not find its own program")?;
    let path = login_path();
    #[cfg(target_os = "macos")]
    if as_service() {
        return launchd::keep(&program, &home, &path, running);
    }
    if running {
        return Ok("Tern's host is already running.".to_owned());
    }
    let process = detached(&program, &home, &path)?;
    Ok(format!("Started Tern's host (process {process})."))
}

/// Whether the host is to be a service of the system's: only the person's own Tern, as built
/// for them.
#[cfg(target_os = "macos")]
fn as_service() -> bool {
    !cfg!(debug_assertions) && std::env::var_os("TERN_HOME").is_none()
}

/// Starts `ternd serve` as a process apart from this one's group, so that what ends whoever
/// asked does not end the host. What it says is kept in its folder.
///
/// On Windows it also has a console of its own that nobody sees. The console of whoever asked
/// would be a window, Tern's app having none to lend, or a terminal; closing either would end
/// the host. The agents it starts share its unseen console in turn.
fn detached(program: &Path, home: &Path, path: &OsStr) -> Result<u32> {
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
    let started = host.spawn().with_context(|| format!("could not start {}", program.display()))?;
    Ok(started.id())
}

/// Keeps this process's own input and output from the processes it starts. Windows gives a
/// new process every handle of this one that may be passed on, not only those it is told of:
/// the host would hold the pipe whoever started `ternd start` reads, and whoever reads it to
/// its end, as Tern's app does, would wait for as long as the host runs.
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
        // SAFETY: each is this process's own standard handle, or none, which the call refuses;
        // only whether a child is given it changes.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// The person's PATH as their own shell makes it for a terminal, then what of this process's it
/// lacks, each folder once. This process's alone where the shell says nothing in time.
fn login_path() -> OsString {
    let own = std::env::var_os("PATH").unwrap_or_default();
    merged(&shell_path().unwrap_or_default(), &own)
}

/// The folders of `first`, then those of `then` not among them, each once and none empty.
fn merged(first: &OsStr, then: &OsStr) -> OsString {
    let mut folders = Vec::new();
    for folder in std::env::split_paths(first).chain(std::env::split_paths(then)) {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| then.to_owned())
}

/// What the person's login shell, set up as for a terminal, has as PATH. Its setup may print
/// anything, so the PATH is said between two marks.
#[cfg(unix)]
fn shell_path() -> Option<OsString> {
    use std::io::Read;
    const MARK: &str = "__TERN_PATH__";
    let shell = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let mut shell = Command::new(shell)
        .args(["-l", "-i", "-c", &format!("echo {MARK}; printenv PATH; echo {MARK}")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = shell.stdout.take()?;
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.read_to_string(&mut text);
        let _ = said.send(text);
    });
    let text = heard.recv_timeout(SHELL_ANSWERS);
    // A shell that is still setting up after this long is not waited for.
    let _ = shell.kill();
    let _ = shell.wait();
    let path = text.ok()?.split(MARK).nth(1)?.trim().to_owned();
    (!path.is_empty()).then(|| path.into())
}

/// A system with no login shell to ask.
#[cfg(not(unix))]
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

    /// What launchd knows the host by.
    const LABEL: &str = "app.capyvibe.tern.host";

    /// How many times loading the agent is tried while launchd lets an older one go.
    const TRIES: u32 = 30;

    /// Has launchd keep the host running from `program`: from now if it does not run, and at
    /// each login. The agent's file is written again whenever it would say something else, as
    /// it does once the app has moved.
    pub(super) fn keep(program: &Path, home: &Path, path: &OsStr, running: bool) -> Result<String> {
        let file = agent_file()?;
        let wanted = definition(program, home, path);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(wanted.as_str()) {
            std::fs::create_dir_all(file.parent().context("an agent's file is in a folder")?)?;
            std::fs::write(&file, &wanted).with_context(|| format!("could not write {}", file.display()))?;
        }
        if running {
            return Ok("Tern's host is already running. It starts again at each login.".to_owned());
        }
        std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
        let domain = format!("gui/{}", user_id()?);
        // launchd reads an agent's file only when it loads it: one loaded before, from an
        // older file or stopped since, is let go first. Not loaded at all, there is nothing to
        // let go.
        let _ = launchctl(&["bootout", &format!("{domain}/{LABEL}")]);
        // While launchd is still letting it go, loading it again fails for a moment.
        let file = file.to_string_lossy();
        let mut tried = 1;
        while let Err(why) = launchctl(&["bootstrap", &domain, &file]) {
            if tried == TRIES {
                bail!("macOS would not start Tern's host: {why}")
            }
            tried += 1;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok("Tern's host is running, and starts again at each login.".to_owned())
    }

    /// The person's own launchd agents' folder, and the host's file in it.
    fn agent_file() -> Result<PathBuf> {
        let user = std::env::var_os("HOME").context("there is no home folder to keep a login item in")?;
        Ok(PathBuf::from(user).join("Library").join("LaunchAgents").join(format!("{LABEL}.plist")))
    }

    /// The agent's definition: the host's program serving, started when it is loaded and again
    /// when it ends any way but well, with the person's PATH, and what it says kept in its
    /// folder.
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
</dict>
</plist>
"#,
            program = text(program.as_os_str()),
            path = text(path),
            log = text(home.join(super::LOG).as_os_str()),
        )
    }

    /// Text as a property list holds it.
    fn escaped(text: &str) -> String {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }

    /// The number this machine knows its user by.
    fn user_id() -> Result<String> {
        let told = Command::new("/usr/bin/id").arg("-u").output().context("could not ask who this user is")?;
        let id = String::from_utf8_lossy(&told.stdout).trim().to_owned();
        if !told.status.success() || id.is_empty() {
            bail!("could not tell who this user is");
        }
        Ok(id)
    }

    /// Asks launchd for something. `Err` is what it said of why not.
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

    #[cfg(target_os = "macos")]
    #[test]
    fn a_login_item_serves_with_the_persons_path_and_comes_back_after_a_crash() {
        let program = Path::new("/Applications/Tern & Co.app/Contents/MacOS/ternd");
        let said =
            launchd::definition(program, Path::new("/Users/ada/.tern"), OsStr::new("/opt/homebrew/bin:/usr/bin"));
        assert!(said.contains("<string>/Applications/Tern &amp; Co.app/Contents/MacOS/ternd</string>"));
        assert!(said.contains("<string>serve</string>"));
        assert!(said.contains("<key>PATH</key>\n\t\t<string>/opt/homebrew/bin:/usr/bin</string>"));
        assert!(said.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert!(said.contains("<string>/Users/ada/.tern/host.log</string>"));
    }
}
