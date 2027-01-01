use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::SystemTime,
};

/// The icebowd a host starts to serve an agent Icebow's tools, and to find what the system allows
/// a program it starts.
#[derive(Debug, Clone)]
pub enum Program {
    /// The host's own program, the host being icebowd: looked for each time, where it is then, as
    /// its folder may have been moved or renamed while the host ran.
    Own,
    /// An icebowd at a path, as a test that runs a host within itself gives the one it built.
    At(PathBuf),
}

impl Program {
    pub(crate) fn now(&self) -> Option<PathBuf> {
        match self {
            Self::Own => icebow_link::own_program(),
            Self::At(program) => Some(program.clone()),
        }
    }
}

/// Whether this is a file the system would run.
pub(crate) fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && may_run(&file))
}

#[cfg(unix)]
fn may_run(file: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.permissions().mode() & 0o111 != 0
}

/// Windows goes by a file's name, which whoever looks for the program has chosen.
#[cfg(not(unix))]
fn may_run(_: &std::fs::Metadata) -> bool {
    true
}

/// The program called `name` on this computer's `PATH`.
pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    std::env::split_paths(&path)
        .flat_map(|folder| endings.iter().map(move |ending| folder.join(format!("{name}{ending}"))))
        .find(|program| is_executable(program))
}

/// The major, minor and patch number of a Node.js.
pub(crate) type NodeVersion = (u32, u32, u32);

/// The version of the Node.js at `program`, which is asked again once the file changes. This runs it
/// with all that Icebow may do, so it must not be one that a plugin brought.
pub(crate) fn node_version(program: &Path) -> Option<NodeVersion> {
    static KNOWN: Mutex<BTreeMap<(PathBuf, Option<SystemTime>), NodeVersion>> = Mutex::new(BTreeMap::new());
    let place = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let changed = std::fs::metadata(&place).and_then(|file| file.modified()).ok();
    let build = (place, changed);
    if let Some(&version) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get(&build) {
        return Some(version);
    }
    let mut asks = std::process::Command::new(program);
    asks.arg("--version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        asks.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let said = asks.output().ok().filter(|said| said.status.success())?;
    let version = parsed_node_version(&String::from_utf8_lossy(&said.stdout))?;
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(build, version);
    Some(version)
}

/// What `node --version` says, as `v24.24.0`.
fn parsed_node_version(said: &str) -> Option<NodeVersion> {
    let numbers = said.trim().strip_prefix('v')?.split(['-', '+']).next()?;
    let mut numbers = numbers.split('.').map(|number| number.parse().ok());
    Some((numbers.next()??, numbers.next()??, numbers.next().flatten().unwrap_or(0)))
}

/// Whether this is a Linux whose C library is musl, which programs built for glibc do not run on.
pub(crate) fn runs_musl() -> bool {
    cfg!(target_os = "linux") && Path::new(&format!("/lib/libc.musl-{}.so.1", std::env::consts::ARCH)).exists()
}

/// Has macOS read this program's bundle now, while the path it was started from is still there.
/// Its frameworks read it from that path the first time they need it, as the window server's does
/// when the host first looks for the system's prompts, and crash if the program's folder has been
/// moved or renamed since it started.
pub fn keep_own_bundle() {
    #[cfg(target_os = "macos")]
    unsafe {
        let bundle = CFBundleGetMainBundle();
        if !bundle.is_null() {
            CFBundleGetIdentifier(bundle);
        }
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFBundleGetMainBundle() -> *const std::ffi::c_void;
    fn CFBundleGetIdentifier(bundle: *const std::ffi::c_void) -> *const std::ffi::c_void;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_says_its_version_with_a_v_and_perhaps_what_build_it_is() {
        assert_eq!(parsed_node_version("v24.24.0\n"), Some((24, 24, 0)));
        assert_eq!(parsed_node_version("v22.21.0-rc.1\r\n"), Some((22, 21, 0)));
        assert_eq!(parsed_node_version("v20.11\n"), Some((20, 11, 0)));
        assert_eq!(parsed_node_version("not-a-version"), None);
    }
}
