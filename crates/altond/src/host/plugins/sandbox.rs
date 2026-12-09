//! OS-level subprocess sandboxing derived from `alton-plugin.json` `permissions`.
//!
//! - **Fail-closed default:** Refuses to spawn a plugin subprocess whenever the platform sandbox
//!   (`sandbox-exec` on macOS, `bwrap` on Linux) is unavailable or unsupported, unless the host
//!   operator explicitly sets `ALTON_PLUGIN_SANDBOX=off`.
//! - **Control-socket & `<ALTON_HOME>` isolation:** Both macOS Seatbelt and Linux `bwrap` mask the
//!   entire `<ALTON_HOME>` directory (`altond.sock`, `altond.local`, `state.sqlite*`, `roles.json`,
//!   `plugins/secrets`, and sibling plugins), re-exposing only the plugin's own code folder
//!   (read-only) and `ALTON_PLUGIN_DATA_DIR` (read-write), plus workspace roots when permitted.
//! - **Secret-service & credential masking:** Blocks `/usr/bin/security` and `SecurityServer` Mach
//!   services on macOS, masks the D-Bus session bus on Linux, and denies `~/.ssh`, `~/.aws`,
//!   `~/.gnupg`, `~/.kube`, `~/.docker`, `~/.config/gh`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`,
//!   `~/.git-credentials`, and `~/.cargo/credentials*` in every `filesystem` mode.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Result, bail};

use super::manifest::PermissionsSpec;

pub(super) const SANDBOX_ENV: &str = "ALTON_PLUGIN_SANDBOX";

const SENSITIVE_HOME_DIRS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".config/gh",
    ".config/gcloud",
    ".azure",
    "Library/Keychains",
    "Library/Cookies",
];

const SENSITIVE_HOME_FILES: &[&str] =
    &[".netrc", ".npmrc", ".pypirc", ".git-credentials", ".cargo/credentials.toml", ".cargo/credentials"];

const PERSONAL_HOME_DIRS_WHEN_FS_NONE: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
    "Library/Mail",
    "Library/Messages",
    "Library/Safari",
];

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

pub(super) struct SandboxPaths<'a> {
    pub(super) alton_home: &'a Path,
    pub(super) plugin_dir: &'a Path,
    pub(super) data_dir: &'a Path,
    pub(super) workspace_roots: &'a [PathBuf],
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

/// Wraps `(program, args)` in an OS sandbox matching `permissions`. Fails closed unless the host
/// operator explicitly opted into unsandboxed execution via `ALTON_PLUGIN_SANDBOX=off`.
///
/// The OS sandbox socket/path deny is the primary guard protecting `altond.sock`; Unix peer-cred
/// PGID matching in `LocalDoor` acts as defense-in-depth.
pub(super) fn availability_trouble() -> Option<&'static str> {
    if sandbox_disabled_by_env() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        if macos_seatbelt_available() {
            None
        } else {
            Some(
                "Plugin OS sandbox (`sandbox-exec`) is unavailable; set `ALTON_PLUGIN_SANDBOX=off` to allow unsandboxed subprocess and MCP plugins.",
            )
        }
    }
    #[cfg(target_os = "linux")]
    {
        if linux_bwrap_path().is_some() {
            None
        } else {
            Some(
                "Plugin OS sandbox (`bwrap`) is unavailable; install bubblewrap or set `ALTON_PLUGIN_SANDBOX=off` to allow unsandboxed subprocess and MCP plugins.",
            )
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Some(
            "Subprocess and MCP plugins require an OS sandbox, which is unavailable on Windows; set `ALTON_PLUGIN_SANDBOX=off` on this host to allow them to run unsandboxed.",
        )
    }
}

pub(super) fn wrap_command(
    program: &str,
    args: &[String],
    permissions: &PermissionsSpec,
    paths: &SandboxPaths<'_>,
) -> Result<SandboxCommand> {
    if sandbox_disabled_by_env() {
        return Ok(SandboxCommand { program: program.to_owned(), args: args.to_vec(), sandboxed: false });
    }

    #[cfg(target_os = "macos")]
    {
        if macos_seatbelt_available() {
            let user_home = std::env::var_os("HOME").map(PathBuf::from);
            let profile = build_macos_sbpl(permissions, paths, user_home.as_deref());
            let mut wrapped = vec!["-p".to_owned(), profile, program.to_owned()];
            wrapped.extend(args.iter().cloned());
            return Ok(SandboxCommand { program: "/usr/bin/sandbox-exec".to_owned(), args: wrapped, sandboxed: true });
        }
        bail!(
            "Plugin OS sandbox (`sandbox-exec`) is unavailable in this environment; refusing to run unsandboxed unless `{SANDBOX_ENV}=off` is set explicitly."
        );
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(bwrap) = linux_bwrap_path() {
            let user_home = std::env::var_os("HOME").map(PathBuf::from);
            let xdg_runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
            let wrapped =
                build_linux_bwrap_args(program, args, permissions, paths, user_home.as_deref(), xdg_runtime.as_deref());
            return Ok(SandboxCommand {
                program: bwrap.to_string_lossy().into_owned(),
                args: wrapped,
                sandboxed: true,
            });
        }
        bail!(
            "Plugin OS sandbox (`bwrap`) is unavailable on this Linux host; install bubblewrap or set `{SANDBOX_ENV}=off` explicitly."
        );
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (program, args, permissions, paths);
        bail!(
            "Plugin OS sandboxing is not supported on this operating system; set `{SANDBOX_ENV}=off` explicitly to allow unsandboxed plugin execution."
        );
    }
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
            let candidate = std::env::var_os("PATH")?
                .to_string_lossy()
                .split(':')
                .map(|dir| PathBuf::from(dir).join("bwrap"))
                .find(|p| p.is_file())?;
            let ok = std::process::Command::new(&candidate)
                .args(["--ro-bind", "/", "/", "--", "/bin/true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            ok.then_some(candidate)
        })
        .as_ref()
}

fn canonical_or_clean(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else { break };
        if let Ok(mut base) = std::fs::canonicalize(parent) {
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return base;
        }
        cur = parent;
    }
    path.to_path_buf()
}

fn sbpl_escape_str(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn sbpl_escape(path: &Path) -> String {
    let resolved = canonical_or_clean(path);
    sbpl_escape_str(&resolved.to_string_lossy())
}

fn allow_ancestor_metadata(rules: &mut String, base: &Path, child: &Path) {
    let base_canon = canonical_or_clean(base);
    let child_canon = canonical_or_clean(child);
    if !child_canon.starts_with(&base_canon) {
        return;
    }
    let mut cur = child_canon.parent();
    while let Some(dir) = cur {
        rules.push_str(&format!(
            "(allow file-read-metadata (literal \"{}\"))\n",
            sbpl_escape_str(&dir.to_string_lossy())
        ));
        if dir == base_canon {
            break;
        }
        cur = dir.parent();
    }
}

/// Builds a macOS Seatbelt SBPL profile enforcing `permissions`.
pub(super) fn build_macos_sbpl(
    permissions: &PermissionsSpec,
    paths: &SandboxPaths<'_>,
    user_home: Option<&Path>,
) -> String {
    let fs_mode = FsMode::parse(&permissions.filesystem);
    let mut rules = String::from("(version 1)\n(allow default)\n");

    // 1. Always block Keychain CLI and SecurityServer / LocalAuthentication Mach services.
    rules.push_str("(deny process-exec (literal \"/usr/bin/security\"))\n");
    rules.push_str(
        "(deny mach-lookup\n  \
           (global-name \"com.apple.SecurityServer\")\n  \
           (global-name \"com.apple.securityd\")\n  \
           (global-name \"com.apple.securityd.xpc\")\n  \
           (global-name \"com.apple.securityd.general\")\n  \
           (global-name \"com.apple.securityd.ckks\")\n  \
           (global-name \"com.apple.CoreAuthentication.agent\"))\n",
    );

    // 2. Network isolation when `permissions.network` is blocked, and unconditional control-socket block.
    if !permissions.network.is_allowed() {
        rules.push_str("(deny network*)\n");
    }
    let raw_sock = sbpl_escape_str(&paths.alton_home.join("altond.sock").to_string_lossy());
    let canon_sock = sbpl_escape(&paths.alton_home.join("altond.sock"));
    rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{canon_sock}\")))\n"));
    if raw_sock != canon_sock {
        rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{raw_sock}\")))\n"));
    }

    // 3. Write confinement unless `filesystem == "host"`.
    let data_escaped = sbpl_escape(paths.data_dir);
    if fs_mode != FsMode::Host {
        rules.push_str("(deny file-write*)\n");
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
    }

    // 4. Mask `<ALTON_HOME>` completely (control socket, loopback secret, SQLite DB, roles/profiles,
    //    secrets vault, and sibling plugins), then re-open ONLY this plugin's code & data dirs + allowed worktrees.
    let home_escaped = sbpl_escape(paths.alton_home);
    let plugin_escaped = sbpl_escape(paths.plugin_dir);
    rules.push_str(&format!("(deny file-read* file-write* (subpath \"{home_escaped}\"))\n"));
    allow_ancestor_metadata(&mut rules, paths.alton_home, paths.plugin_dir);
    allow_ancestor_metadata(&mut rules, paths.alton_home, paths.data_dir);
    rules.push_str(&format!("(allow file-read* (subpath \"{plugin_escaped}\"))\n"));
    rules.push_str(&format!("(allow file-read* file-write* (subpath \"{data_escaped}\"))\n"));

    if fs_mode != FsMode::None {
        for root in paths.workspace_roots {
            let root_escaped = sbpl_escape(root);
            allow_ancestor_metadata(&mut rules, paths.alton_home, root);
            rules.push_str(&format!("(allow file-read* (subpath \"{root_escaped}\"))\n"));
            if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) {
                rules.push_str(&format!("(allow file-write* (subpath \"{root_escaped}\"))\n"));
            }
        }
    }

    // 5. Always block sensitive user credential directories & dotfiles, plus personal folders when `filesystem == "none"`.
    if let Some(uh_path) = user_home {
        let uh = sbpl_escape(uh_path);
        for dir in SENSITIVE_HOME_DIRS {
            rules.push_str(&format!("(deny file-read* file-write* (subpath \"{uh}/{dir}\"))\n"));
        }
        for file in SENSITIVE_HOME_FILES {
            rules.push_str(&format!("(deny file-read* file-write* (literal \"{uh}/{file}\"))\n"));
        }
        if fs_mode == FsMode::None {
            for personal in PERSONAL_HOME_DIRS_WHEN_FS_NONE {
                rules.push_str(&format!("(deny file-read* file-write* (subpath \"{uh}/{personal}\"))\n"));
            }
        }
    }

    rules
}

/// Builds Bubblewrap (`bwrap`) CLI arguments enforcing `permissions` on Linux across ALL `filesystem`
/// modes (including `host`), masking `<ALTON_HOME>`, credential dirs/dotfiles, and D-Bus Secret Service.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn build_linux_bwrap_args(
    program: &str,
    args: &[String],
    permissions: &PermissionsSpec,
    paths: &SandboxPaths<'_>,
    user_home: Option<&Path>,
    xdg_runtime_dir: Option<&Path>,
) -> Vec<String> {
    let fs_mode = FsMode::parse(&permissions.filesystem);
    let root_bind = if fs_mode == FsMode::Host { "--bind" } else { "--ro-bind" };
    let mut wrapped = vec![
        root_bind.to_owned(),
        "/".to_owned(),
        "/".to_owned(),
        "--dev".to_owned(),
        "/dev".to_owned(),
        "--proc".to_owned(),
        "/proc".to_owned(),
        "--bind".to_owned(),
        "/tmp".to_owned(),
        "/tmp".to_owned(),
        "--die-with-parent".to_owned(),
    ];

    // Mask `<ALTON_HOME>` (`altond.sock`, `altond.local`, `state.sqlite*`, `plugins/secrets`, sibling plugins)
    // with an empty tmpfs, then re-mount only this plugin's code dir (ro) and data dir (rw).
    let ah = paths.alton_home.to_string_lossy().into_owned();
    let pd = paths.plugin_dir.to_string_lossy().into_owned();
    let dd = paths.data_dir.to_string_lossy().into_owned();
    wrapped.extend(["--tmpfs".to_owned(), ah]);
    if paths.plugin_dir.exists() {
        wrapped.extend(["--ro-bind".to_owned(), pd.clone(), pd]);
    }
    if paths.data_dir.exists() {
        wrapped.extend(["--bind".to_owned(), dd.clone(), dd]);
    }

    if fs_mode != FsMode::None {
        let wt_flag = if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) { "--bind" } else { "--ro-bind" };
        for root in paths.workspace_roots.iter().filter(|p| p.exists()) {
            let s = root.to_string_lossy().into_owned();
            wrapped.extend([wt_flag.to_owned(), s.clone(), s]);
        }
    }

    if let Some(uh) = user_home {
        for dir in SENSITIVE_HOME_DIRS {
            let candidate = uh.join(dir);
            if candidate.is_dir() {
                wrapped.extend(["--tmpfs".to_owned(), candidate.to_string_lossy().into_owned()]);
            }
        }
        for file in SENSITIVE_HOME_FILES {
            let candidate = uh.join(file);
            if candidate.is_file() {
                wrapped.extend([
                    "--ro-bind".to_owned(),
                    "/dev/null".to_owned(),
                    candidate.to_string_lossy().into_owned(),
                ]);
            }
        }
        if fs_mode == FsMode::None {
            for personal in PERSONAL_HOME_DIRS_WHEN_FS_NONE {
                let candidate = uh.join(personal);
                if candidate.is_dir() {
                    wrapped.extend(["--tmpfs".to_owned(), candidate.to_string_lossy().into_owned()]);
                }
            }
        }
    }

    // Mask D-Bus session bus so `secret-tool` / `org.freedesktop.secrets` cannot be reached.
    if let Some(xdg) = xdg_runtime_dir {
        let bus = xdg.join("bus");
        if bus.exists() {
            wrapped.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), bus.to_string_lossy().into_owned()]);
        }
    }

    if !permissions.network.is_allowed() {
        wrapped.push("--unshare-net".to_owned());
    }

    wrapped.push("--".to_owned());
    wrapped.push(program.to_owned());
    wrapped.extend(args.iter().cloned());
    wrapped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::plugins::manifest::NetworkPermission;

    #[test]
    fn sbpl_and_bwrap_isolate_control_socket_alton_home_keychain_and_dotfiles() {
        let tmp = std::env::temp_dir().join(format!("alton-sbx-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let alton_home = tmp.join("alton-home");
        let plugin_dir = alton_home.join("plugins/demo");
        let data_dir = alton_home.join("plugins/data/demo");
        let fake_home = tmp.join("user-home");
        let xdg = tmp.join("xdg");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(fake_home.join(".ssh")).unwrap();
        std::fs::write(fake_home.join(".netrc"), "machine x password y").unwrap();
        std::fs::create_dir_all(&xdg).unwrap();
        std::fs::write(xdg.join("bus"), "").unwrap();

        let perms =
            PermissionsSpec { network: NetworkPermission::Blocked, filesystem: "none".into(), secrets: Vec::new() };
        let paths = SandboxPaths {
            alton_home: &alton_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        let profile = build_macos_sbpl(&perms, &paths, Some(&fake_home));

        assert!(profile.contains("(deny network*)"));
        assert!(profile.contains("altond.sock"));
        assert!(profile.contains("/usr/bin/security"));
        assert!(profile.contains("com.apple.SecurityServer"));
        assert!(profile.contains(".ssh"));
        assert!(profile.contains(".netrc"));

        let host_fs_perms =
            PermissionsSpec { network: NetworkPermission::Blocked, filesystem: "host".into(), secrets: Vec::new() };
        let bwrap_args = build_linux_bwrap_args(
            "node",
            &["server.mjs".into()],
            &host_fs_perms,
            &paths,
            Some(&fake_home),
            Some(&xdg),
        );
        assert!(
            bwrap_args.contains(&"--unshare-net".to_owned()),
            "Linux filesystem:host must still enforce --unshare-net"
        );
        assert!(bwrap_args.iter().any(|a| a.contains("alton-home")), "Linux bwrap must mask alton_home");
        assert!(bwrap_args.iter().any(|a| a.contains(".ssh")), "Linux bwrap must mask ~/.ssh");
        assert!(bwrap_args.iter().any(|a| a.contains(".netrc")), "Linux bwrap must mask ~/.netrc");
        assert!(
            bwrap_args.iter().any(|a| Path::new(a).file_name() == Some(std::ffi::OsStr::new("bus"))),
            "Linux bwrap must mask D-Bus session bus"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_blocks_altond_sock_secrets_and_security_cli_at_runtime() {
        if !macos_seatbelt_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("alton-sbx-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let alton_home = tmp.join("alton-home");
        let plugin_dir = alton_home.join("plugins/demo");
        let data_dir = alton_home.join("plugins/data/demo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(alton_home.join("altond.local"), "secret-token").unwrap();
        std::fs::write(alton_home.join("state.sqlite"), "sqlite-secret").unwrap();
        std::fs::write(plugin_dir.join("ok.txt"), "readable").unwrap();

        let perms = PermissionsSpec {
            network: NetworkPermission::Unrestricted,
            filesystem: "none".into(),
            secrets: Vec::new(),
        };
        let paths = SandboxPaths {
            alton_home: &alton_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        let profile = build_macos_sbpl(&perms, &paths, None);

        // Plugin's own file is readable:
        let ok = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/cat"])
            .arg(plugin_dir.join("ok.txt"))
            .output()
            .unwrap();
        assert!(ok.status.success());

        // altond.local and state.sqlite inside alton_home are denied:
        let denied_local = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/cat"])
            .arg(alton_home.join("altond.local"))
            .output()
            .unwrap();
        assert!(!denied_local.status.success(), "sandboxed plugin must not read altond.local");

        // /usr/bin/security execution is denied:
        let denied_sec = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/security", "help"])
            .output()
            .unwrap();
        assert!(!denied_sec.status.success(), "sandboxed plugin must not execute /usr/bin/security");

        // Connecting to altond.sock inside alton_home is denied even with network: true:
        let sock_path = alton_home.join("altond.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let denied_sock = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/nc", "-U", "-G", "1", "-z"])
            .arg(&sock_path)
            .output()
            .unwrap();
        assert!(!denied_sock.status.success(), "sandboxed plugin must be refused when connecting to altond.sock");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
