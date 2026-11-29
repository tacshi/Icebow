//! What the host's system has to allow before an agent can use the computer as a person at it
//! does: see the screen, use the mouse and keyboard, open every folder without a command being
//! stopped to ask (`docs/protocol.md`, "Permissions").
//!
//! An agent is a child of the host, and what it runs is a child of the agent. macOS asks about
//! all of them as the program responsible for them, which is the host, or the app or terminal
//! that started it: what that is allowed, every agent the host starts is allowed, and a question
//! the system has for one of them it puts as that program's. So the host asks for these itself,
//! on its own screen, where a person answers once for every session to come. It checks them in a
//! program of its own that it starts, which finds them as a program an agent starts would: the
//! system tells a process that is running some of this once, and does not tell it again.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::Result;
use tern_proto::Permissions;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;

/// How long a check in a program of the host's is waited for, before this process checks.
const CHECKING: Duration = Duration::from_secs(5);

/// What the host's system allows the agents it starts, as a program it starts now finds it:
/// `program` is the host's own, which says as `ternd permissions`. With none, or one that does
/// not say, this process checks.
pub(crate) async fn stand(program: Option<&Path>) -> Permissions {
    if let Some(program) = program
        && let Some(told) = checked_by(program).await
    {
        return told;
    }
    here()
}

/// How they stand as this process finds them: what `ternd permissions` prints.
pub fn here() -> Permissions {
    system::stand()
}

/// Asks the system for the one the host knows as `id`, on this machine's screen: the system's
/// own question where it has one, and its settings opened where that is allowed.
pub(crate) fn ask(id: &str) -> Result<()> {
    system::ask(id)
}

/// What `program` says of them, run as `ternd permissions`: `None` if it says nothing readable
/// in time.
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

/// Windows asks nothing of a program before it sees the screen or uses the mouse and keyboard.
/// What it keeps for a person whatever is allowed is said where it applies.
#[cfg(windows)]
mod system {
    use anyhow::{Result, bail};
    use tern_proto::{Permission, Permissions};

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
                 keeps two things for a person: windows run as administrator, and its own prompts to allow a change.",
            ),
        ];
        Permissions { program: String::new(), needed }
    }

    pub(super) fn ask(_: &str) -> Result<()> {
        bail!("Windows asks nothing for that: an agent here has it already.")
    }
}

/// A system Tern knows of nothing to allow on.
#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use anyhow::{Result, bail};
    use tern_proto::Permissions;

    pub(super) fn stand() -> Permissions {
        Permissions::default()
    }

    pub(super) fn ask(_: &str) -> Result<()> {
        bail!("Tern knows of nothing to allow on this computer.")
    }
}
