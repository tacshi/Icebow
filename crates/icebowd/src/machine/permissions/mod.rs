use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::Result;
use icebow_proto::Permissions;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;

const CHECKING: Duration = Duration::from_secs(5);

pub(crate) async fn stand(program: Option<PathBuf>) -> Permissions {
    if let Some(program) = program
        && let Some(told) = checked_by(&program).await
    {
        return told;
    }
    here()
}

pub fn here() -> Permissions {
    system::stand()
}

pub(crate) async fn ask(id: String) -> Result<()> {
    tokio::task::spawn_blocking(move || system::ask(&id)).await?
}

async fn checked_by(program: &Path) -> Option<Permissions> {
    let run = tokio::process::Command::new(program)
        .arg("permissions")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let told = tokio::time::timeout(CHECKING, run).await.ok()?.ok()?;
    if !told.status.success() {
        return None;
    }
    serde_json::from_slice(&told.stdout).ok()
}

#[cfg(windows)]
mod system {
    use anyhow::{Result, bail};
    use icebow_proto::{Permission, Permissions};

    pub(super) fn stand() -> Permissions {
        let allowed = |id: &str, name: &str, about: &str| Permission {
            id: id.to_owned(),
            name: name.to_owned(),
            about: about.to_owned(),
            allowed: Some(true),
            how: String::new(),
            askable: false,
        };
        let needed = vec![
            allowed("screen", "Screen", "See the screen: take screenshots of it. Windows asks nothing for this."),
            allowed(
                "input",
                "Mouse and keyboard",
                "Use the mouse and keyboard as a person at this computer does. Windows asks nothing for this, and \
                 keeps some things for a person at it: its lock screen, its own prompts to allow a change or to \
                 give a password, and windows run as administrator.",
            ),
        ];
        Permissions { program: String::new(), needed }
    }

    pub(super) fn ask(_: &str) -> Result<()> {
        bail!("Windows asks nothing for that: an agent here has it already.")
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use anyhow::{Result, bail};
    use icebow_proto::Permissions;

    pub(super) fn stand() -> Permissions {
        Permissions::default()
    }

    pub(super) fn ask(_: &str) -> Result<()> {
        bail!("Icebow knows of nothing to allow on this computer.")
    }
}
