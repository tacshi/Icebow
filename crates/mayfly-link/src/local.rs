//! Where a host keeps its files, and the socket its own screen reaches it on.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Mayfly's folder on this machine: `~/.mayfly`, or what `MAYFLY_HOME` names.
pub fn home() -> PathBuf {
    if let Some(home) = std::env::var_os("MAYFLY_HOME") {
        return PathBuf::from(home);
    }
    let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(user).join(".mayfly")
}

/// What a person calls this machine: the name its owner gave it, as the system shows it, or
/// else its name on the network without the domain. `None` where the system tells an app
/// neither: a phone keeps the name its owner gave it to itself. The system is asked once.
pub fn machine_name() -> Option<String> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return None;
        }
        let said = |program: &str, arguments: &[&str]| {
            let answer = std::process::Command::new(program).args(arguments).output().ok()?;
            let name = String::from_utf8(answer.stdout).ok()?;
            let name = name.trim();
            (answer.status.success() && !name.is_empty()).then(|| name.to_owned())
        };
        let given = if cfg!(target_os = "macos") { said("scutil", &["--get", "ComputerName"]) } else { None };
        given
            .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|name| !name.trim().is_empty()))
            .or_else(|| said("hostname", &[]).map(|name| name.split('.').next().unwrap_or_default().to_owned()))
            .filter(|name| !name.is_empty())
    })
    .clone()
}

/// The daemon's local socket inside `home`. Only this machine's user can reach it.
pub fn socket(home: &Path) -> PathBuf {
    home.join("mayflyd.sock")
}
