//! OS-level subprocess sandboxing derived from `alton-plugin.json` `permissions`.
//!
//! - **Fail-closed default:** Refuses to spawn a plugin subprocess whenever the platform sandbox
//!   (`sandbox-exec` on macOS, `bwrap` on Linux, Low-IL restricted token + Job Object + mandatory
//!   label sealing on Windows) is unavailable or unsupported, unless the host operator explicitly
//!   sets `ALTON_PLUGIN_SANDBOX=off`.
//! - **Control-socket & `<ALTON_HOME>` isolation:** macOS Seatbelt and Linux `bwrap` mask the
//!   entire `<ALTON_HOME>` directory (`altond.sock`, `altond.local`, `state.sqlite*`, `roles.json`,
//!   `plugins/secrets`, and sibling plugins), re-exposing only the plugin's own code folder
//!   (read-only) and `ALTON_PLUGIN_DATA_DIR` (read-write), plus workspace roots when permitted.
//!   Windows seals `<ALTON_HOME>` files (`altond.local`, `state.sqlite*`, `roles.json`) and
//!   private directories (`plugins/secrets`, `tsnet`, `hosts`) with Medium Mandatory Level
//!   `NO_READ_UP | NO_WRITE_UP` while running plugins in a Low-Integrity restricted token inside
//!   a UI-restricted Job Object.
//! - **Secret-service & credential masking:** Blocks `/usr/bin/security` and `SecurityServer` Mach
//!   services on macOS, masks the D-Bus session bus on Linux, and denies `~/.ssh`, `~/.aws`,
//!   `~/.gnupg`, `~/.kube`, `~/.docker`, `~/.config/gh`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`,
//!   `~/.git-credentials`, and `~/.cargo/credentials*` in every `filesystem` mode.

#[cfg(windows)]
#[path = "sandbox_windows.rs"]
mod windows;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
};

use anyhow::{Result, bail};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Command,
};

use super::manifest::PermissionsSpec;
use crate::machine::terminals::job::Tree;

pub(super) const SANDBOX_ENV: &str = "ALTON_PLUGIN_SANDBOX";

pub(super) const PASSTHROUGH_OS_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "SYSTEMROOT",
    "COMSPEC",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
];

const SENSITIVE_HOME_DIRS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".config/gh",
    ".config/gcloud",
    ".azure",
    ".claude",
    ".codex",
    ".gemini",
    ".config/opencode",
    ".config/claude",
    ".config/1Password",
    ".1password",
    ".local/share/keyrings",
    ".password-store",
    ".config/google-chrome",
    ".mozilla",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/Arc",
    "Library/Application Support/1Password",
];

const SENSITIVE_HOME_FILES: &[&str] = &[
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".cargo/credentials.toml",
    ".cargo/credentials",
    ".claude.json",
    ".zsh_history",
    ".bash_history",
    ".lesshst",
    ".psql_history",
    ".mysql_history",
    ".sqlite_history",
    ".node_repl_history",
    ".python_history",
];

const PERSONAL_HOME_DIRS_NON_HOST: &[&str] = &[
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

#[cfg_attr(windows, allow(dead_code))]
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

pub(super) struct SpawnConfig<'a> {
    pub(super) program: &'a str,
    pub(super) args: &'a [String],
    pub(super) current_dir: &'a Path,
    pub(super) env: &'a BTreeMap<String, String>,
    pub(super) extra_env: &'a [(&'a str, String)],
    pub(super) permissions: &'a PermissionsSpec,
    pub(super) paths: &'a SandboxPaths<'a>,
}

pub(super) type ChildStdin = Box<dyn AsyncWrite + Unpin + Send>;
pub(super) type ChildStdout = Box<dyn AsyncRead + Unpin + Send>;
pub(super) type ChildStderr = Box<dyn AsyncRead + Unpin + Send>;

enum ChildHandleInner {
    Tokio(Box<tokio::process::Child>),
    #[cfg(windows)]
    Windows(windows::WindowsChildHandle),
}

pub(super) struct ChildHandle(ChildHandleInner);

impl ChildHandle {
    #[cfg(windows)]
    fn from_windows(child: windows::WindowsChildHandle) -> Self {
        Self(ChildHandleInner::Windows(child))
    }

    pub(super) async fn kill_and_wait(&mut self) {
        match &mut self.0 {
            ChildHandleInner::Tokio(child) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
            #[cfg(windows)]
            ChildHandleInner::Windows(child) => {
                child.kill_and_wait().await;
            }
        }
    }
}

pub(super) struct SpawnedChild {
    pub(super) pid: Option<u32>,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: ChildStdout,
    pub(super) stderr: ChildStderr,
    pub(super) tree: Option<Tree>,
    pub(super) handle: ChildHandle,
    pub(super) sandboxed: bool,
}

#[cfg(windows)]
pub(super) fn seal_private_dir(dir: &Path) -> Result<()> {
    windows::seal_private_dir(dir)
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
    #[cfg(target_os = "windows")]
    {
        if windows::is_available() {
            None
        } else {
            Some(
                "Plugin OS sandbox (Windows Low-Integrity restricted token and Job Object) is unavailable; set `ALTON_PLUGIN_SANDBOX=off` to allow unsandboxed subprocess and MCP plugins.",
            )
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Some(
            "Subprocess and MCP plugins require an OS sandbox, which is unavailable on this operating system; set `ALTON_PLUGIN_SANDBOX=off` on this host to allow them to run unsandboxed.",
        )
    }
}

/// Clears `altond`'s own environment and passes only minimal OS runtime paths plus declared vars.
pub(super) fn configure_clean_child_env(
    cmd: &mut Command,
    declared_env: &BTreeMap<String, String>,
    workspace_roots: &[PathBuf],
) {
    cmd.env_clear();
    for key in PASSTHROUGH_OS_ENV {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    #[cfg(windows)]
    for extra_win_key in ["PATHEXT", "SYSTEMDRIVE"] {
        if let Some(val) = std::env::var_os(extra_win_key) {
            cmd.env(extra_win_key, val);
        }
    }
    let roots_str: Vec<String> = workspace_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if let Ok(roots_json) = serde_json::to_string(&roots_str) {
        cmd.env("ALTON_WORKSPACE_ROOTS", roots_json);
    }
    cmd.envs(declared_env);
}

/// Spawns a plugin subprocess inside the platform OS sandbox (or unsandboxed only when
/// `ALTON_PLUGIN_SANDBOX=off` is explicitly set).
pub(super) fn spawn_child(cfg: &SpawnConfig<'_>) -> Result<SpawnedChild> {
    #[cfg(windows)]
    if !sandbox_disabled_by_env() {
        if !windows::is_available() {
            bail!(
                "Plugin OS sandbox (Windows restricted token / Job Object) is unavailable in this environment; refusing to run unsandboxed unless `{SANDBOX_ENV}=off` is set explicitly."
            );
        }
        return windows::spawn_sandboxed(cfg);
    }

    let wrapped = wrap_command(cfg.program, cfg.args, cfg.permissions, cfg.paths)?;
    let mut cmd = Command::new(&wrapped.program);
    configure_clean_child_env(&mut cmd, cfg.env, cfg.paths.workspace_roots);
    for (k, v) in cfg.extra_env {
        cmd.env(k, v);
    }
    cmd.args(&wrapped.args)
        .current_dir(cfg.current_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    cmd.process_group(0);

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("could not spawn `{}`: {e}", cfg.program))?;
    let pid = child.id();
    let tree = Tree::of(pid);
    let Some(stdin) = child.stdin.take() else {
        if let Some(t) = tree.as_ref() {
            t.end();
        }
        bail!("missing child stdin");
    };
    let Some(stdout) = child.stdout.take() else {
        if let Some(t) = tree.as_ref() {
            t.end();
        }
        bail!("missing child stdout");
    };
    let Some(stderr) = child.stderr.take() else {
        if let Some(t) = tree.as_ref() {
            t.end();
        }
        bail!("missing child stderr");
    };

    Ok(SpawnedChild {
        pid,
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        tree,
        handle: ChildHandle(ChildHandleInner::Tokio(Box::new(child))),
        sandboxed: wrapped.sandboxed,
    })
}

fn wrap_command(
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
            let user_home = std::env::var_os("HOME").map(PathBuf::from).or_else(crate::projects::home_dir);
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
            let user_home = std::env::var_os("HOME").map(PathBuf::from).or_else(crate::projects::home_dir);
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
    use std::os::unix::fs::PermissionsExt;
    static BWRAP: OnceLock<Option<PathBuf>> = OnceLock::new();
    BWRAP
        .get_or_init(|| {
            let candidate = std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join("bwrap"))
                .find(|p| p.metadata().is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0))?;
            let ok = std::process::Command::new(&candidate)
                .args(["--ro-bind", "/", "/", "--", "true"])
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

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn sbpl_escape_str(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn sbpl_escape(path: &Path) -> String {
    let resolved = canonical_or_clean(path);
    sbpl_escape_str(&resolved.to_string_lossy())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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

    // 2. Network isolation when `permissions.network` is blocked, and unconditional local AF_UNIX socket block
    //    (allowing only `/var/run/mDNSResponder` for DNS resolution when network is permitted).
    if !permissions.network.is_allowed() {
        rules.push_str("(deny network*)\n");
    } else {
        rules.push_str("(deny network-outbound (remote unix-socket))\n");
        rules.push_str(
            "(allow network-outbound\n  \
               (remote unix-socket (path-literal \"/var/run/mDNSResponder\"))\n  \
               (remote unix-socket (path-literal \"/private/var/run/mDNSResponder\")))\n",
        );
    }
    let raw_sock = sbpl_escape_str(&paths.alton_home.join("altond.sock").to_string_lossy());
    let canon_sock = sbpl_escape(&paths.alton_home.join("altond.sock"));
    rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{canon_sock}\")))\n"));
    if raw_sock != canon_sock {
        rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{raw_sock}\")))\n"));
    }
    let tsnet_dir = paths.alton_home.join("tsnet");
    let raw_tsnet_sock = sbpl_escape_str(&tsnet_dir.join("dial.sock").to_string_lossy());
    let canon_tsnet_sock = sbpl_escape(&tsnet_dir.join("dial.sock"));
    rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{canon_tsnet_sock}\")))\n"));
    if raw_tsnet_sock != canon_tsnet_sock {
        rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{raw_tsnet_sock}\")))\n"));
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

    // 4. Mask personal folders when `filesystem != "host"` BEFORE opening permitted workspace roots
    //    so a workspace inside `~/Documents/...` still opens when `worktree_read`/`worktree_write`,
    //    while unrelated personal folders stay closed.
    if fs_mode != FsMode::Host
        && let Some(uh_path) = user_home
    {
        let uh = sbpl_escape(uh_path);
        for personal in PERSONAL_HOME_DIRS_NON_HOST {
            rules.push_str(&format!("(deny file-read* file-write* (subpath \"{uh}/{personal}\"))\n"));
        }
    }

    // 5. Open permitted workspace roots when `filesystem != "none"`.
    let canon_alton_home = canonical_or_clean(paths.alton_home);
    let canon_worktrees_root = canon_alton_home.join("worktrees");
    if fs_mode != FsMode::None {
        for root in paths.workspace_roots {
            let root_escaped = sbpl_escape(root);
            rules.push_str(&format!("(allow file-read* (subpath \"{root_escaped}\"))\n"));
            if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) {
                rules.push_str(&format!("(allow file-write* (subpath \"{root_escaped}\"))\n"));
            }
        }
    }

    // 6. Mask `<ALTON_HOME>` AFTER general workspace roots (so even when `$HOME` is a workspace root,
    //    `~/.alton` — `altond.sock`, `altond.local`, `state.sqlite*`, `roles.json`, `plugins/secrets`,
    //    and sibling plugins — remains completely sealed), then re-open ONLY this plugin's code & data
    //    dirs plus any active worktree strictly under `<ALTON_HOME>/worktrees`.
    let home_escaped = sbpl_escape(paths.alton_home);
    let plugin_escaped = sbpl_escape(paths.plugin_dir);
    rules.push_str(&format!("(deny file-read* file-write* (subpath \"{home_escaped}\"))\n"));
    allow_ancestor_metadata(&mut rules, paths.alton_home, paths.plugin_dir);
    allow_ancestor_metadata(&mut rules, paths.alton_home, paths.data_dir);
    rules.push_str(&format!("(allow file-read* (subpath \"{plugin_escaped}\"))\n"));
    rules.push_str(&format!("(allow file-read* file-write* (subpath \"{data_escaped}\"))\n"));
    if fs_mode != FsMode::None {
        for root in paths.workspace_roots {
            let canon_root = canonical_or_clean(root);
            if canon_root.starts_with(&canon_worktrees_root) && canon_root != canon_worktrees_root {
                let root_escaped = sbpl_escape_str(&canon_root.to_string_lossy());
                allow_ancestor_metadata(&mut rules, paths.alton_home, &canon_root);
                rules.push_str(&format!("(allow file-read* (subpath \"{root_escaped}\"))\n"));
                if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) {
                    rules.push_str(&format!("(allow file-write* (subpath \"{root_escaped}\"))\n"));
                }
            }
        }
    }

    // 7. Always block sensitive user credential directories, dotfiles, and `<ALTON_HOME>/tsnet`
    //    LAST (Seatbelt is last-match-wins) so no workspace root (including `$HOME` or symlinks)
    //    can ever re-open them.
    let raw_tsnet_dir = sbpl_escape_str(&tsnet_dir.to_string_lossy());
    let canon_tsnet_dir = sbpl_escape(&tsnet_dir);
    rules.push_str(&format!("(deny file-read* file-write* (subpath \"{canon_tsnet_dir}\"))\n"));
    if raw_tsnet_dir != canon_tsnet_dir {
        rules.push_str(&format!("(deny file-read* file-write* (subpath \"{raw_tsnet_dir}\"))\n"));
    }
    rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{canon_tsnet_sock}\")))\n"));
    if raw_tsnet_sock != canon_tsnet_sock {
        rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{raw_tsnet_sock}\")))\n"));
    }
    if let Some(uh_path) = user_home {
        let uh = sbpl_escape(uh_path);
        for dir in SENSITIVE_HOME_DIRS {
            rules.push_str(&format!("(deny file-read* file-write* (subpath \"{uh}/{dir}\"))\n"));
            let target = uh_path.join(dir);
            if let Ok(canon_target) = std::fs::canonicalize(&target) {
                let escaped = sbpl_escape_str(&canon_target.to_string_lossy());
                if escaped != format!("{uh}/{dir}") {
                    rules.push_str(&format!("(deny file-read* file-write* (subpath \"{escaped}\"))\n"));
                }
            }
        }
        for file in SENSITIVE_HOME_FILES {
            rules.push_str(&format!("(deny file-read* file-write* (literal \"{uh}/{file}\"))\n"));
            let target = uh_path.join(file);
            if let Ok(canon_target) = std::fs::canonicalize(&target) {
                let escaped = sbpl_escape_str(&canon_target.to_string_lossy());
                if escaped != format!("{uh}/{file}") {
                    rules.push_str(&format!("(deny file-read* file-write* (literal \"{escaped}\"))\n"));
                }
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
        "--tmpfs".to_owned(),
        "/tmp".to_owned(),
        "--unshare-pid".to_owned(),
        "--die-with-parent".to_owned(),
    ];
    if fs_mode != FsMode::Host && Path::new("/run").is_dir() {
        wrapped.extend(["--tmpfs".to_owned(), "/run".to_owned()]);
        if permissions.network.is_allowed() && Path::new("/run/systemd/resolve").is_dir() {
            wrapped.extend([
                "--ro-bind".to_owned(),
                "/run/systemd/resolve".to_owned(),
                "/run/systemd/resolve".to_owned(),
            ]);
        }
    }

    if fs_mode != FsMode::Host
        && let Some(uh) = user_home
    {
        for personal in PERSONAL_HOME_DIRS_NON_HOST {
            let candidate = uh.join(personal);
            if candidate.is_dir() {
                wrapped.extend(["--tmpfs".to_owned(), candidate.to_string_lossy().into_owned()]);
            }
        }
    }

    let canon_alton_home = canonical_or_clean(paths.alton_home);
    let canon_worktrees_root = canon_alton_home.join("worktrees");
    let wt_flag = if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) { "--bind" } else { "--ro-bind" };

    if fs_mode != FsMode::None {
        for root in paths.workspace_roots.iter().filter(|p| p.exists()) {
            let canon_root = canonical_or_clean(root);
            if !canon_root.starts_with(&canon_alton_home) {
                let s = root.to_string_lossy().into_owned();
                wrapped.extend([wt_flag.to_owned(), s.clone(), s]);
            }
        }
    }

    // Mask `<ALTON_HOME>` (`altond.sock`, `altond.local`, `state.sqlite*`, `plugins/secrets`, sibling plugins)
    // AFTER general workspace roots so `$HOME` in `workspace_roots` can never re-expose `<ALTON_HOME>`,
    // then re-mount only this plugin's code dir (ro), data dir (rw), and active `<ALTON_HOME>/worktrees/*`.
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
        for root in paths.workspace_roots.iter().filter(|p| p.exists()) {
            let canon_root = canonical_or_clean(root);
            if canon_root.starts_with(&canon_worktrees_root) && canon_root != canon_worktrees_root {
                let s = canon_root.to_string_lossy().into_owned();
                wrapped.extend([wt_flag.to_owned(), s.clone(), s]);
            }
        }
    }

    // Mask sensitive credential dirs & dotfiles LAST so no workspace root can uncover them.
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
        assert!(bwrap_args.contains(&"--unshare-pid".to_owned()), "Linux bwrap must isolate PID namespace");

        // Regression test: when `$HOME` itself is in `workspace_roots` (e.g. a no-project session),
        // `<ALTON_HOME>` and sensitive dotfiles/dirs must still be masked AFTER `$HOME` is opened!
        let home_as_root = vec![fake_home.clone(), alton_home.join("worktrees/w1/repo")];
        std::fs::create_dir_all(&home_as_root[1]).unwrap();
        let wt_perms = PermissionsSpec {
            network: NetworkPermission::Blocked,
            filesystem: "worktree_read".into(),
            secrets: Vec::new(),
        };
        let home_root_paths = SandboxPaths {
            alton_home: &alton_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &home_as_root,
        };
        let sbpl_home_ws = build_macos_sbpl(&wt_perms, &home_root_paths, Some(&fake_home));
        let allow_fake_home_pos = sbpl_home_ws.find("user-home\"))\n").expect("workspace root opened");
        let deny_alton_home_pos =
            sbpl_home_ws.rfind("(deny file-read* file-write* (subpath").expect("deny rules emitted");
        assert!(
            deny_alton_home_pos > allow_fake_home_pos,
            "SBPL must mask <ALTON_HOME> and sensitive dotfiles AFTER workspace_roots"
        );

        let bwrap_home_ws = build_linux_bwrap_args(
            "node",
            &["server.mjs".into()],
            &wt_perms,
            &home_root_paths,
            Some(&fake_home),
            Some(&xdg),
        );
        let ro_home_idx = bwrap_home_ws.iter().position(|a| a.ends_with("user-home")).unwrap();
        let tmpfs_alton_idx = bwrap_home_ws.iter().position(|a| a.ends_with("alton-home")).unwrap();
        let tmpfs_ssh_idx = bwrap_home_ws.iter().position(|a| a.ends_with(".ssh")).unwrap();
        assert!(tmpfs_alton_idx > ro_home_idx, "bwrap must mask <ALTON_HOME> after binding $HOME workspace_root");
        assert!(tmpfs_ssh_idx > ro_home_idx, "bwrap must mask ~/.ssh after binding $HOME workspace_root");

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

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn windows_sandbox_blocks_alton_home_secrets_and_write_escape_at_runtime() {
        use tokio::io::AsyncReadExt;

        assert!(windows::is_available(), "Windows Low-IL restricted token + Job Object sandbox must be available");
        let tmp = std::env::temp_dir().join(format!("alton-win-sbx-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let alton_home = tmp.join("alton-home");
        let plugin_dir = alton_home.join("plugins").join("demo");
        let data_dir = alton_home.join("plugins").join("data").join("demo");
        let secrets_dir = alton_home.join("plugins").join("secrets");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&secrets_dir).unwrap();
        std::fs::write(alton_home.join("altond.local"), r#"{"port":9999,"secret":"topsecret"}"#).unwrap();
        std::fs::write(alton_home.join("state.sqlite"), "sqlite-secret").unwrap();
        std::fs::write(secrets_dir.join("linear.vault.json"), r#"{"LINEAR_API_KEY":"dpapi:deadbeef"}"#).unwrap();
        std::fs::write(plugin_dir.join("ok.txt"), "readable").unwrap();

        let probe_script = plugin_dir.join("probe.mjs");
        std::fs::write(
            &probe_script,
            r#"import fs from 'node:fs';
import path from 'node:path';

const altonHome = process.env.PROBE_ALTON_HOME;
const pluginDir = process.env.PROBE_PLUGIN_DIR;
const dataDir = process.env.ALTON_PLUGIN_DATA_DIR;
const hostTarget = process.env.PROBE_HOST_TARGET;

const result = {
  readOwnOk: false,
  writeDataOk: false,
  writeTmpOk: false,
  readLocalErr: null,
  readSqliteErr: null,
  readSecretErr: null,
  writePluginErr: null,
  writeHostErr: null,
};

try {
  result.readOwnOk = fs.readFileSync(path.join(pluginDir, 'ok.txt'), 'utf8') === 'readable';
} catch {}
try {
  fs.writeFileSync(path.join(dataDir, 'out.txt'), 'ok');
  result.writeDataOk = true;
} catch {}
try {
  fs.writeFileSync(path.join(process.env.TEMP, 'scratch.txt'), 'ok');
  result.writeTmpOk = true;
} catch {}
try {
  fs.readFileSync(path.join(altonHome, 'altond.local'), 'utf8');
} catch (e) {
  result.readLocalErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(altonHome, 'state.sqlite'), 'utf8');
} catch (e) {
  result.readSqliteErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(altonHome, 'plugins', 'secrets', 'linear.vault.json'), 'utf8');
} catch (e) {
  result.readSecretErr = e.code || String(e);
}
try {
  fs.writeFileSync(path.join(pluginDir, 'tamper.txt'), 'bad');
} catch (e) {
  result.writePluginErr = e.code || String(e);
}
try {
  fs.writeFileSync(hostTarget, 'bad');
} catch (e) {
  result.writeHostErr = e.code || String(e);
}
process.stdout.write(JSON.stringify(result) + '\n');
"#,
        )
        .unwrap();

        let host_target = tmp.join("host-escape.txt");
        let perms = PermissionsSpec {
            network: NetworkPermission::Unrestricted,
            filesystem: "host".into(),
            secrets: Vec::new(),
        };
        let paths = SandboxPaths {
            alton_home: &alton_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        let mut env = BTreeMap::new();
        env.insert("PROBE_ALTON_HOME".into(), alton_home.to_string_lossy().into_owned());
        env.insert("PROBE_PLUGIN_DIR".into(), plugin_dir.to_string_lossy().into_owned());
        env.insert("PROBE_HOST_TARGET".into(), host_target.to_string_lossy().into_owned());
        let extra_env = [("ALTON_PLUGIN_DATA_DIR", data_dir.to_string_lossy().into_owned())];
        let cfg = SpawnConfig {
            program: "node",
            args: &["probe.mjs".into()],
            current_dir: &plugin_dir,
            env: &env,
            extra_env: &extra_env,
            permissions: &perms,
            paths: &paths,
        };
        let mut child = windows::spawn_sandboxed(&cfg).expect("spawn windows sandboxed probe");
        assert!(child.sandboxed);

        let mut stdout_text = String::new();
        let mut stderr_text = String::new();
        child.stdout.read_to_string(&mut stdout_text).await.unwrap();
        child.stderr.read_to_string(&mut stderr_text).await.unwrap();
        child.handle.kill_and_wait().await;
        drop(child.tree);

        let parsed: serde_json::Value = serde_json::from_str(stdout_text.trim())
            .unwrap_or_else(|e| panic!("invalid probe json `{stdout_text}` (stderr: `{stderr_text}`): {e}"));
        assert_eq!(parsed["readOwnOk"], true, "plugin must read its own code dir: {parsed}");
        assert_eq!(parsed["writeDataOk"], true, "plugin must write its own data dir: {parsed}");
        assert_eq!(parsed["writeTmpOk"], true, "plugin must write its sandbox TEMP dir: {parsed}");
        assert!(parsed["readLocalErr"].is_string(), "sandbox must deny reading altond.local: {parsed}");
        assert!(parsed["readSqliteErr"].is_string(), "sandbox must deny reading state.sqlite: {parsed}");
        assert!(parsed["readSecretErr"].is_string(), "sandbox must deny reading plugins/secrets: {parsed}");
        assert!(parsed["writePluginErr"].is_string(), "sandbox must deny modifying plugin_dir: {parsed}");
        assert!(parsed["writeHostErr"].is_string(), "sandbox must deny writing outside data_dir: {parsed}");
        assert!(!host_target.exists(), "host escape file must not be created");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
