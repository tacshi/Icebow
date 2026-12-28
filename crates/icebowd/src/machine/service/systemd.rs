//! Keeps the host running through systemd: a service of the person's own, so their agents, their Git
//! and their keys are as in their terminal, kept through a sign-out where the system lets it linger.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};

const UNIT: &str = "icebow-host.service";

/// Whether systemd runs services for this person. It does not in most containers.
pub(super) fn is_here() -> bool {
    systemctl(&["show-environment"]).is_ok()
}

pub(super) fn let_go() {
    let _ = systemctl(&["stop", UNIT]);
}

pub(super) fn keep(program: &Path, home: &Path, path: &OsStr, running: bool) -> Result<String> {
    let file = unit_file()?;
    let wanted = definition(program, home, path);
    if std::fs::read_to_string(&file).ok().as_deref() != Some(wanted.as_str()) {
        std::fs::create_dir_all(file.parent().context("a service's file is in a folder")?)?;
        std::fs::write(&file, &wanted).with_context(|| format!("could not write {}", file.display()))?;
        ask(&["daemon-reload"])?;
    }
    ask(&["enable", UNIT])?;
    let again = if lingers() {
        "It starts again whenever this computer does."
    } else {
        "It stops when you sign out. To keep it running, run: sudo loginctl enable-linger $USER"
    };
    if running {
        return Ok(format!("Icebow's host is already running. {again}"));
    }
    // systemd opens the host's log itself, before the host can make the folder.
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    let log_offset = super::host_log_len(home);
    let restarted = ask(&["restart", UNIT]);
    if restarted.is_err() || !super::wait_for_alive(home, super::SERVE_READY_WAIT) {
        let why = super::last_host_log_error_since(&home.join(super::LOG), log_offset);
        // Else systemd goes on starting it, beside the one that is started without it. It stays
        // enabled, as it may well start the next time this computer does.
        let_go();
        restarted?;
        match why {
            Some(why) => bail!("{why}"),
            None => bail!("it did not become ready within {} seconds", super::SERVE_READY_WAIT.as_secs()),
        }
    }
    Ok(format!("Icebow's host is running. {again}"))
}

pub(super) fn stop() -> Result<()> {
    let _ = systemctl(&["disable", "--now", UNIT]);
    if let Ok(file) = unit_file()
        && file.is_file()
    {
        let _ = std::fs::remove_file(&file);
        let _ = systemctl(&["daemon-reload"]);
    }
    Ok(())
}

/// Whether the person's services run while they are signed out, once that has been asked for.
fn lingers() -> bool {
    // SAFETY: `geteuid` takes nothing and cannot fail.
    let user = unsafe { libc::geteuid() }.to_string();
    // Refused to some who sign in from afar: what follows tells whether it took. Named, as this
    // may be in the session of another person, who used `su`.
    let _ = Command::new("loginctl").args(["--no-ask-password", "enable-linger", &user]).output();
    let told = Command::new("loginctl").args(["show-user", &user, "--property=Linger", "--value"]).output();
    told.is_ok_and(|told| String::from_utf8_lossy(&told.stdout).trim() == "yes")
}

fn unit_file() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|folder| folder.is_absolute());
    let config = match config {
        Some(config) => config,
        None => PathBuf::from(std::env::var_os("HOME").context("there is no home folder to keep a service in")?)
            .join(".config"),
    };
    Ok(config.join("systemd").join("user").join(UNIT))
}

fn definition(program: &Path, home: &Path, path: &OsStr) -> String {
    // What an agent started that runs out of memory ends alone, and its host stays.
    format!(
        "[Unit]
Description=Icebow's host
Documentation=https://icebow.dev

[Service]
ExecStart={program} serve
Environment={path}
StandardError=append:{log}
Restart=on-failure
RestartSec=2
KillMode=mixed
TimeoutStopSec={stop}
OOMPolicy=continue

[Install]
WantedBy=default.target
",
        program = quoted(&program.to_string_lossy()).replace('$', "$$"),
        path = quoted(&format!("PATH={}", path.to_string_lossy())),
        log = home.join(super::LOG).to_string_lossy().replace('%', "%%"),
        stop = super::STOP_GRACE.as_secs(),
    )
}

/// One word of a unit's line, however it is spelt.
fn quoted(word: &str) -> String {
    let mut out = String::from("\"");
    for c in word.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '%' => out.push_str("%%"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn ask(arguments: &[&str]) -> Result<()> {
    systemctl(arguments).map_err(|why| anyhow::anyhow!("systemd would not {}: {why}", arguments[0]))
}

fn systemctl(arguments: &[&str]) -> Result<(), String> {
    let mut command = Command::new("systemctl");
    command.arg("--user").args(arguments);
    // Missing for one who became this person with `su` or `sudo -u`, whose services still run.
    if std::env::var_os("XDG_RUNTIME_DIR").is_none_or(|folder| folder.is_empty()) {
        // SAFETY: `geteuid` takes nothing and cannot fail.
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{}", unsafe { libc::geteuid() }));
    }
    let told = command.output().map_err(|why| why.to_string())?;
    if told.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&told.stderr);
    Err(said.lines().find(|line| !line.trim().is_empty()).unwrap_or("it gave no reason").trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_serves_with_the_persons_path_and_comes_back_after_a_crash() {
        let said = definition(
            Path::new("/home/ada/100% \"mine\"/icebowd"),
            Path::new("/home/ada/.icebow"),
            OsStr::new("/home/ada/.local/bin:/usr/bin"),
        );
        assert!(said.contains(r#"ExecStart="/home/ada/100%% \"mine\"/icebowd" serve"#), "{said}");
        assert!(said.contains("Environment=\"PATH=/home/ada/.local/bin:/usr/bin\""));
        assert!(said.contains("StandardError=append:/home/ada/.icebow/host.log"));
        assert!(said.contains("Restart=on-failure") && said.contains("WantedBy=default.target"));
    }
}
