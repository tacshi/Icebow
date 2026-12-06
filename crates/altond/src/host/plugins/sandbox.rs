//! OS-level subprocess sandboxing derived from `alton-plugin.json` `permissions`.
//!
//! - **macOS:** Seatbelt (`sandbox-exec -p <sbpl>`) enforcing network denial when `network: []`,
//!   write confinement to `ALTON_PLUGIN_DATA_DIR` + `/tmp` (plus workspace roots for `worktree_write`),
//!   and explicit read/write denial on `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.config/gh`, and
//!   `<ALTON_HOME>/state.sqlite*`. Automatically falls back if `altond` is already inside an outer
//!   non-nestable Seatbelt sandbox or when `ALTON_PLUGIN_SANDBOX=off`.
//! - **Linux:** `bwrap` (Bubblewrap) read-only root + `--unshare-net` when `bwrap` is installed.
//! - **Windows / Unix:** Process-group / Win32 JobObject tree termination handled in `subprocess.rs`.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use super::manifest::PermissionsSpec;

const SANDBOX_ENV: &str = "ALTON_PLUGIN_SANDBOX";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FsMode {
    None,
    WorktreeRead,
    WorktreeWrite,
    Host,
}

impl FsMode {
    pub(super) fn parse(raw: &str) -> Self {
        match raw.trim() {
            "worktree_read" => Self::WorktreeRead,
            "worktree_write" => Self::WorktreeWrite,
            "host" => Self::Host,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SandboxCommand {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) sandboxed: bool,
}

pub(super) fn sandbox_disabled_by_env() -> bool {
    let disabled = std::env::var(SANDBOX_ENV)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "false" | "none"));
    if disabled {
        static LOGGED: OnceLock<()> = OnceLock::new();
        LOGGED.get_or_init(|| {
            crate::host_log!("plugin OS sandboxing disabled via {SANDBOX_ENV}=off");
        });
    }
    disabled
}

/// Wraps `(program, args)` in an OS sandbox matching `permissions` when supported on this host.
pub(super) fn wrap_command(
    program: &str,
    args: &[String],
    permissions: &PermissionsSpec,
    alton_home: &Path,
    data_dir: &Path,
    workspace_roots: &[PathBuf],
) -> SandboxCommand {
    let passthrough = || SandboxCommand { program: program.to_owned(), args: args.to_vec(), sandboxed: false };
    if sandbox_disabled_by_env() {
        return passthrough();
    }

    #[cfg(target_os = "macos")]
    {
        if macos_seatbelt_available() {
            let profile = build_macos_sbpl(permissions, alton_home, data_dir, workspace_roots);
            let mut wrapped = vec!["-p".to_owned(), profile, program.to_owned()];
            wrapped.extend(args.iter().cloned());
            return SandboxCommand { program: "/usr/bin/sandbox-exec".to_owned(), args: wrapped, sandboxed: true };
        }
    }

    #[cfg(target_os = "linux")]
    {
        let fs_mode = FsMode::parse(&permissions.filesystem);
        if fs_mode != FsMode::Host
            && let Some(bwrap) = linux_bwrap_path()
        {
            let mut wrapped = vec![
                "--ro-bind".to_owned(),
                "/".to_owned(),
                "/".to_owned(),
                "--dev".to_owned(),
                "/dev".to_owned(),
                "--proc".to_owned(),
                "/proc".to_owned(),
                "--bind".to_owned(),
                data_dir.to_string_lossy().into_owned(),
                data_dir.to_string_lossy().into_owned(),
                "--bind".to_owned(),
                "/tmp".to_owned(),
                "/tmp".to_owned(),
                "--die-with-parent".to_owned(),
            ];
            let secrets_dir = alton_home.join("plugins").join("secrets");
            if secrets_dir.is_dir() {
                wrapped.extend(["--tmpfs".to_owned(), secrets_dir.to_string_lossy().into_owned()]);
            }
            if permissions.network.is_empty() {
                wrapped.push("--unshare-net".to_owned());
            }
            if fs_mode == FsMode::WorktreeWrite {
                for root in workspace_roots.iter().filter(|p| p.is_dir()) {
                    let s = root.to_string_lossy().into_owned();
                    wrapped.extend(["--bind".to_owned(), s.clone(), s]);
                }
            }
            wrapped.push("--".to_owned());
            wrapped.push(program.to_owned());
            wrapped.extend(args.iter().cloned());
            return SandboxCommand { program: bwrap.to_string_lossy().into_owned(), args: wrapped, sandboxed: true };
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (permissions, alton_home, data_dir, workspace_roots);

    passthrough()
}

#[cfg(target_os = "macos")]
pub(super) fn macos_seatbelt_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

#[cfg(target_os = "linux")]
fn linux_bwrap_path() -> Option<&'static PathBuf> {
    static BWRAP: OnceLock<Option<PathBuf>> = OnceLock::new();
    BWRAP
        .get_or_init(|| {
            std::env::var_os("PATH")?
                .to_string_lossy()
                .split(':')
                .map(|dir| PathBuf::from(dir).join("bwrap"))
                .find(|candidate| candidate.is_file())
        })
        .as_ref()
}

fn sbpl_escape(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolved.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")
}

/// Builds a macOS Seatbelt SBPL profile enforcing `permissions`.
pub(super) fn build_macos_sbpl(
    permissions: &PermissionsSpec,
    alton_home: &Path,
    data_dir: &Path,
    workspace_roots: &[PathBuf],
) -> String {
    let fs_mode = FsMode::parse(&permissions.filesystem);
    let mut rules = String::from("(version 1)\n(allow default)\n");

    // 1. Network isolation when `permissions.network` is empty.
    if permissions.network.is_empty() {
        rules.push_str("(deny network*)\n");
    }

    // 2. Write confinement unless `filesystem == "host"`.
    if fs_mode != FsMode::Host {
        rules.push_str("(deny file-write*)\n");
        let data_escaped = sbpl_escape(data_dir);
        rules.push_str(&format!(
            "(allow file-write*\n  \
               (subpath \"{data_escaped}\")\n  \
               (subpath \"/tmp\")\n  \
               (subpath \"/private/tmp\")\n  \
               (subpath \"/var/folders\")\n  \
               (subpath \"/private/var/folders\")\n  \
               (literal \"/dev/null\")\n  \
               (literal \"/dev/tty\")\n  \
               (literal \"/dev/dtracehelper\")\n  \
               (literal \"/dev/urandom\")\n  \
               (literal \"/dev/random\"))\n"
        ));
        if fs_mode == FsMode::WorktreeWrite {
            for root in workspace_roots.iter().filter(|p| p.exists()) {
                rules.push_str(&format!("(allow file-write* (subpath \"{}\"))\n", sbpl_escape(root)));
            }
        }
    }

    // 3. Worktree read isolation when `filesystem == "none"`.
    if fs_mode == FsMode::None {
        let worktrees = alton_home.join("worktrees");
        rules.push_str(&format!("(deny file-read* (subpath \"{}\"))\n", sbpl_escape(&worktrees)));
    }

    // 4. Always protect Alton's core SQLite database and sensitive user credential directories.
    let home_escaped = sbpl_escape(alton_home);
    rules.push_str(&format!(
        "(deny file-read* file-write*\n  \
           (subpath \"{home_escaped}/plugins/secrets\")\n  \
           (literal \"{home_escaped}/state.sqlite\")\n  \
           (literal \"{home_escaped}/state.sqlite-wal\")\n  \
           (literal \"{home_escaped}/state.sqlite-shm\"))\n"
    ));
    if let Some(user_home) = std::env::var_os("HOME").map(PathBuf::from) {
        let uh = sbpl_escape(&user_home);
        for sensitive in [".ssh", ".aws", ".gnupg", ".kube", ".config/gh"] {
            rules.push_str(&format!("(deny file-read* file-write* (subpath \"{uh}/{sensitive}\"))\n"));
        }
    }

    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbpl_denies_network_when_empty_and_protects_state_sqlite_and_ssh() {
        let perms =
            PermissionsSpec { network: Vec::new(), filesystem: "none".into(), exec: Vec::new(), secrets: Vec::new() };
        let alton_home = Path::new("/tmp/alton-sbpl-home");
        let data_dir = Path::new("/tmp/alton-sbpl-home/plugins/data/demo");
        let profile = build_macos_sbpl(&perms, alton_home, data_dir, &[]);

        assert!(profile.contains("(deny network*)"));
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("state.sqlite"));
        assert!(profile.contains(".ssh"));

        let net_perms = PermissionsSpec {
            network: vec!["api.example.com".into()],
            filesystem: "worktree_write".into(),
            exec: Vec::new(),
            secrets: Vec::new(),
        };
        let profile_net = build_macos_sbpl(&net_perms, alton_home, data_dir, &[PathBuf::from("/tmp")]);
        assert!(!profile_net.contains("(deny network*)"));
        assert!(profile_net.contains("(deny file-write*)"));
        assert!(profile_net.contains("state.sqlite"));
    }
}
