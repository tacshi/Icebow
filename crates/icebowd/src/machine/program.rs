use std::path::{Path, PathBuf};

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
