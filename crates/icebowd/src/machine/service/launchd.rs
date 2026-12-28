//! Keeps the host running through launchd: a login item of the person's own.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail};

const LABEL: &str = "dev.icebow.app.host";

const TRIES: u32 = 30;

pub(super) fn let_go() {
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
        // Else launchd goes on starting it, beside the one that is started without it.
        let_go();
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
