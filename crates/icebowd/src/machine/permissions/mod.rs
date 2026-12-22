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

    const UAC: &str = "uac";

    pub(super) fn stand() -> Permissions {
        let allowed = |id: &str, name: &str, about: &str| Permission {
            id: id.to_owned(),
            name: name.to_owned(),
            about: about.to_owned(),
            allowed: Some(true),
            how: String::new(),
            askable: false,
            ..Permission::default()
        };
        let uac_allowed = crate::machine::screen::helper_ready();
        let needed = vec![
            allowed("screen", "Screen", "Take screenshots."),
            allowed("input", "Mouse and keyboard", "Click and type in other apps."),
            Permission {
                id: UAC.to_owned(),
                name: "Admin & UAC prompts".to_owned(),
                about: "Control UAC prompts, apps run as administrator, and the lock screen.".to_owned(),
                allowed: Some(uac_allowed),
                how: if uac_allowed {
                    String::new()
                } else {
                    "This installs a background service. Windows asks you to confirm once.".to_owned()
                },
                askable: true,
                ..Permission::default()
            },
        ];
        Permissions { program: String::new(), needed }
    }

    pub(super) fn ask(id: &str) -> Result<()> {
        match id {
            UAC => crate::machine::screen::request_install_helper(),
            _ => bail!("Windows asks nothing for that: an agent here has it already."),
        }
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
