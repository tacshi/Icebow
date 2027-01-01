//! OS-level subprocess sandboxing derived from `icebow-plugin.json` `permissions`.
//!
//! - **Fail-closed default:** Refuses to spawn a plugin subprocess whenever the platform sandbox
//!   (`sandbox-exec` on macOS, `bwrap` on Linux, AppContainer / per-plugin Restricted-SID Low-IL
//!   token + Job Object + `<ICEBOW_HOME>` sealing on Windows) is unavailable or unsupported, unless
//!   the host operator explicitly sets `ICEBOW_PLUGIN_SANDBOX=off`.
//! - **Control-socket & `<ICEBOW_HOME>` isolation:** macOS Seatbelt and Linux `bwrap` mask the
//!   entire `<ICEBOW_HOME>` directory (`icebowd.sock`, `icebowd.local`, `state.sqlite*`, `roles.json`,
//!   `plugins/secrets`, and sibling plugins), re-exposing only the plugin's own code folder
//!   and [`RUNTIMES`] (read-only) and `ICEBOW_PLUGIN_DATA_DIR` (read-write), plus workspace roots
//!   (including `<ICEBOW_HOME>/worktrees`) when permitted. Windows seals `<ICEBOW_HOME>` files and private
//!   directories, isolates per-plugin code and `plugins\data\<id>` folders via per-plugin
//!   Restricted SIDs and Protected DACLs without ever touching user repository NTFS ACLs/SACLs,
//!   and enforces network lockdown when `permissions.network` is blocked.
//! - **Secret-service, developer-folder & credential masking:** Blocks `/usr/bin/security` and
//!   `SecurityServer` Mach services on macOS, masks the D-Bus session bus on Linux, blocks
//!   developer workspace folders under `$HOME` when `filesystem == "none"`, and denies `~/.ssh`,
//!   `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.docker`, `~/.config/gh`, `~/.netrc`, `~/.npmrc`,
//!   `~/.pypirc`, `~/.git-credentials`, and `~/.cargo/credentials*` (including canonical symlink
//!   targets on both macOS and Linux) in every `filesystem` mode.
//! - **No microphone or camera:** Icebow has the microphone for dictation, and a program it starts
//!   could record by that permission. macOS denies both devices; on Linux neither they nor the
//!   sockets of the sound servers are there. Windows keeps the microphone from no program,
//!   not even in an AppContainer: only a Node.js whose files are limited cannot record, as it
//!   neither loads native code nor starts programs. [`Unasked`] tells the user.

pub(crate) mod network;
#[cfg(windows)]
mod windows;
#[cfg(any(windows, test))]
mod windows_preload;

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

use crate::machine::terminals::job::Tree;

pub(in crate::host::plugins) const SANDBOX_ENV: &str = "ICEBOW_PLUGIN_SANDBOX";

/// The folder of `<ICEBOW_HOME>` for the programs Icebow downloads to run plugins on. Every plugin
/// may read it and none may write to it.
pub(in crate::host::plugins) const RUNTIMES: &str = "runtimes";

pub(in crate::host::plugins) const PASSTHROUGH_OS_ENV: &[&str] = &[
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
    ".config/systemd",
    ".config/autostart",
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
    "Library/LaunchAgents",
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
    ".bashrc",
    ".bash_profile",
    ".profile",
    ".zshrc",
    ".zprofile",
    ".zshenv",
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

/// Standard developer workspace folders under `$HOME` (matching `projects.rs` `KEPT_IN` plus common
/// repository roots) masked when `permissions.filesystem == "none"`, while keeping `~/.nvm`,
/// `~/.cargo`, `~/.rustup`, `~/.volta`, `~/.bun`, and `~/.local` toolchains accessible.
const DEV_HOME_DIRS_FS_NONE: &[&str] = &[
    "Code",
    "code",
    "Projects",
    "projects",
    "Developer",
    "dev",
    "src",
    "repos",
    "work",
    "workspace",
    "workspaces",
    "git",
    "GitHub",
    "github",
    "Sites",
    "source",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host::plugins) enum FsMode {
    None,
    WorktreeRead,
    WorktreeWrite,
    Host,
}

impl FsMode {
    pub(in crate::host::plugins) fn parse(raw: &str) -> Self {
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
pub(in crate::host::plugins) struct SandboxCommand {
    pub(in crate::host::plugins) program: String,
    pub(in crate::host::plugins) args: Vec<String>,
    pub(in crate::host::plugins) sandboxed: bool,
}

pub(in crate::host::plugins) struct SandboxPaths<'a> {
    pub(in crate::host::plugins) icebow_home: &'a Path,
    pub(in crate::host::plugins) plugin_dir: &'a Path,
    pub(in crate::host::plugins) data_dir: &'a Path,
    pub(in crate::host::plugins) workspace_roots: &'a [PathBuf],
}

#[derive(Debug, Clone, Copy)]
pub(in crate::host::plugins) struct SandboxPolicy<'a> {
    pub(in crate::host::plugins) network: &'a network::NetworkPermission,
    pub(in crate::host::plugins) filesystem: &'a str,
}

pub(in crate::host::plugins) struct SpawnConfig<'a> {
    pub(in crate::host::plugins) plugin_id: &'a str,
    pub(in crate::host::plugins) program: &'a str,
    pub(in crate::host::plugins) args: &'a [String],
    pub(in crate::host::plugins) current_dir: &'a Path,
    pub(in crate::host::plugins) env: &'a BTreeMap<String, String>,
    pub(in crate::host::plugins) extra_env: &'a [(&'a str, String)],
    pub(in crate::host::plugins) permissions: SandboxPolicy<'a>,
    pub(in crate::host::plugins) paths: &'a SandboxPaths<'a>,
    pub(in crate::host::plugins) proxy: Option<&'a network::ProxyEndpoint>,
}

pub(in crate::host::plugins) type ChildStdin = Box<dyn AsyncWrite + Unpin + Send>;
pub(in crate::host::plugins) type ChildStdout = Box<dyn AsyncRead + Unpin + Send>;
pub(in crate::host::plugins) type ChildStderr = Box<dyn AsyncRead + Unpin + Send>;

enum ChildHandleInner {
    Tokio(Box<tokio::process::Child>),
    #[cfg(windows)]
    Windows(windows::WindowsChildHandle),
}

pub(in crate::host::plugins) struct ChildHandle(ChildHandleInner);

impl ChildHandle {
    #[cfg(windows)]
    fn from_windows(child: windows::WindowsChildHandle) -> Self {
        Self(ChildHandleInner::Windows(child))
    }

    /// How a program that closed its output went, to be said after what it failed to do: nothing
    /// when it is still there a moment later.
    pub(in crate::host::plugins) async fn exit_note(&mut self) -> String {
        for _ in 0..10 {
            let left = match &mut self.0 {
                ChildHandleInner::Tokio(child) => child.try_wait().ok().flatten(),
                #[cfg(windows)]
                ChildHandleInner::Windows(child) => child.exit_status(),
            };
            if let Some(status) = left {
                return format!(" ({status})");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        String::new()
    }

    pub(in crate::host::plugins) async fn kill_and_wait(&mut self) {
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

pub(in crate::host::plugins) struct SpawnedChild {
    pub(in crate::host::plugins) pid: Option<u32>,
    pub(in crate::host::plugins) stdin: ChildStdin,
    pub(in crate::host::plugins) stdout: ChildStdout,
    pub(in crate::host::plugins) stderr: ChildStderr,
    pub(in crate::host::plugins) tree: Option<Tree>,
    pub(in crate::host::plugins) handle: ChildHandle,
    pub(in crate::host::plugins) sandboxed: bool,
}

pub(in crate::host::plugins) fn sandbox_disabled_by_env() -> bool {
    let disabled = crate::current_host_overrides().is_some_and(|o| o.plugin_sandbox_off)
        || std::env::var(SANDBOX_ENV)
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

/// What this computer cannot keep from a plugin, though the plugin does not ask for it. Only Windows has
/// any of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::host::plugins) struct Unasked {
    /// Whatever the user can read, by a plugin that asks for project files at most.
    pub(in crate::host::plugins) reads_user_files: bool,
    pub(in crate::host::plugins) records: bool,
}

impl Unasked {
    /// What a plugin run by `command` gets.
    #[cfg_attr(not(windows), allow(unused_variables))]
    pub(in crate::host::plugins) fn of(command: &[String], permissions: SandboxPolicy<'_>, plugin_dir: &Path) -> Self {
        #[cfg(windows)]
        if let Some(program) = command.first() {
            return Self {
                reads_user_files: windows::reads_user_files(program, permissions, plugin_dir),
                records: windows::can_record(program, permissions, plugin_dir),
            };
        }
        Self::default()
    }

    /// It in words for the user, but for what `known` had already.
    pub(in crate::host::plugins) fn beyond(self, known: Self) -> impl Iterator<Item = &'static str> {
        let reads = "Can read any file you can, not only your projects: Windows cannot limit this plugin's program.";
        let records = "Can record with this computer's microphone: Windows cannot refuse it to this plugin's program.";
        [
            (self.reads_user_files && !known.reads_user_files).then_some(reads),
            (self.records && !known.records).then_some(records),
        ]
        .into_iter()
        .flatten()
    }
}

/// Reports whether the platform plugin sandbox is unavailable (when not explicitly disabled).
pub(in crate::host::plugins) fn availability_trouble() -> Option<&'static str> {
    if sandbox_disabled_by_env() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        if macos_seatbelt_available() {
            None
        } else {
            Some(
                "Plugin OS sandbox (`sandbox-exec`) is unavailable; set `ICEBOW_PLUGIN_SANDBOX=off` to allow unsandboxed subprocess and MCP plugins.",
            )
        }
    }
    #[cfg(target_os = "linux")]
    {
        if linux_bwrap_path().is_some() {
            None
        } else {
            Some(
                "Plugin OS sandbox (`bwrap`) is unavailable; install bubblewrap or set `ICEBOW_PLUGIN_SANDBOX=off` to allow unsandboxed subprocess and MCP plugins.",
            )
        }
    }
    #[cfg(target_os = "windows")]
    {
        if windows::is_available() {
            None
        } else {
            Some(
                "Plugin OS sandbox (Windows restricted token and Job Object) is unavailable; set `ICEBOW_PLUGIN_SANDBOX=off` to allow unsandboxed subprocess and MCP plugins.",
            )
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Some(
            "Subprocess and MCP plugins require an OS sandbox, which is unavailable on this operating system; set `ICEBOW_PLUGIN_SANDBOX=off` on this host to allow them to run unsandboxed.",
        )
    }
}

/// Clears `icebowd`'s own environment and passes only minimal OS runtime paths plus declared vars.
pub(in crate::host::plugins) fn configure_clean_child_env(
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
        cmd.env("ICEBOW_WORKSPACE_ROOTS", roots_json);
    }
    cmd.envs(declared_env);
}

/// Spawns a plugin subprocess inside the platform OS sandbox (or unsandboxed only when
/// `ICEBOW_PLUGIN_SANDBOX=off` is explicitly set).
pub(in crate::host::plugins) fn spawn_child(cfg: &SpawnConfig<'_>) -> Result<SpawnedChild> {
    if cfg.permissions.network.is_named() && cfg.proxy.is_none() {
        bail!(
            "Plugin `{}` lists named servers in `permissions.network`, but its local proxy is not running; refusing to start with open network.",
            cfg.plugin_id
        );
    }

    #[cfg(windows)]
    if !sandbox_disabled_by_env() {
        if !windows::is_available() {
            bail!(
                "Plugin OS sandbox (Windows restricted token / Job Object) is unavailable in this environment; refusing to run unsandboxed unless `{SANDBOX_ENV}=off` is set explicitly."
            );
        }
        return windows::spawn_sandboxed(cfg);
    }

    let wrapped = wrap_command(cfg.plugin_id, cfg.program, cfg.args, cfg.permissions, cfg.paths, cfg.proxy)?;
    let mut cmd = Command::new(&wrapped.program);
    configure_clean_child_env(&mut cmd, cfg.env, cfg.paths.workspace_roots);
    for (k, v) in cfg.extra_env {
        cmd.env(k, v);
    }
    apply_named_proxy_env(&mut cmd, cfg.permissions, cfg.proxy);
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

const PROXY_OVERRIDE_ENV_KEYS: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "NODE_USE_ENV_PROXY",
    "ICEBOW_PROXY_PORT",
    "ICEBOW_PROXY_TOKEN",
];

fn apply_named_proxy_env(cmd: &mut Command, permissions: SandboxPolicy<'_>, proxy: Option<&network::ProxyEndpoint>) {
    if !permissions.network.is_named() {
        return;
    }
    for key in PROXY_OVERRIDE_ENV_KEYS {
        cmd.env_remove(key);
    }
    match proxy {
        Some(network::ProxyEndpoint::Tcp { port, token }) => {
            let url = network::ProxyEndpoint::proxy_url_for_port(*port, token);
            for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
                cmd.env(key, &url);
            }
            cmd.env("NODE_USE_ENV_PROXY", "1");
        }
        #[cfg(unix)]
        Some(network::ProxyEndpoint::Unix { token, .. }) => {
            cmd.env(network::forwarder::FORWARDER_TOKEN_ENV, token);
        }
        None => {}
    }
}

fn wrap_command(
    plugin_id: &str,
    program: &str,
    args: &[String],
    permissions: SandboxPolicy<'_>,
    paths: &SandboxPaths<'_>,
    proxy: Option<&network::ProxyEndpoint>,
) -> Result<SandboxCommand> {
    if sandbox_disabled_by_env() {
        return Ok(SandboxCommand { program: program.to_owned(), args: args.to_vec(), sandboxed: false });
    }

    #[cfg(target_os = "macos")]
    {
        if macos_seatbelt_available() {
            let user_home = std::env::var_os("HOME").map(PathBuf::from).or_else(crate::projects::home_dir);
            let proxy_port = proxy.and_then(network::ProxyEndpoint::tcp_port);
            let profile = build_macos_sbpl(permissions, paths, user_home.as_deref(), proxy_port)?;
            let mut wrapped = vec!["-p".to_owned(), profile, program.to_owned()];
            wrapped.extend(args.iter().cloned());
            return Ok(SandboxCommand { program: "/usr/bin/sandbox-exec".to_owned(), args: wrapped, sandboxed: true });
        }
        let _ = plugin_id;
        bail!(
            "Plugin OS sandbox (`sandbox-exec`) is unavailable in this environment; refusing to run unsandboxed unless `{SANDBOX_ENV}=off` is set explicitly."
        );
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(bwrap) = linux_bwrap_path() {
            let user_home = std::env::var_os("HOME").map(PathBuf::from).or_else(crate::projects::home_dir);
            // A host that no desktop session started is not told of it, and it is there all the same.
            let mut runtime_dirs = vec![PathBuf::from(format!("/run/user/{}", unsafe { libc::geteuid() }))];
            if let Some(named) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
                && named != runtime_dirs[0]
            {
                runtime_dirs.push(named);
            }
            let wrapped = build_linux_bwrap_args(
                plugin_id,
                program,
                args,
                permissions,
                paths,
                user_home.as_deref(),
                &runtime_dirs,
                proxy,
            )?;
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
        let _ = (plugin_id, program, args, permissions, paths, proxy);
        bail!(
            "Plugin OS sandboxing is not supported on this operating system; set `{SANDBOX_ENV}=off` explicitly to allow unsandboxed plugin execution."
        );
    }
}

#[cfg(target_os = "macos")]
pub(in crate::host::plugins) fn macos_seatbelt_available() -> bool {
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
pub(in crate::host::plugins) fn build_macos_sbpl(
    permissions: SandboxPolicy<'_>,
    paths: &SandboxPaths<'_>,
    user_home: Option<&Path>,
    proxy_port: Option<u16>,
) -> Result<String> {
    let fs_mode = FsMode::parse(permissions.filesystem);
    if fs_mode != FsMode::None && paths.icebow_home.is_dir() {
        let _ = std::fs::create_dir_all(paths.icebow_home.join("worktrees"));
    }
    let canon_icebow_home = canonical_or_clean(paths.icebow_home);
    let canon_worktrees_root = canon_icebow_home.join("worktrees");
    let canon_user_home = user_home.map(canonical_or_clean);

    let mut rules = String::from("(version 1)\n(allow default)\n");

    // 1. Always block Keychain CLI, LaunchServices / AppleEvents / launchctl sandbox escapes,
    //    and microphone/camera devices.
    rules.push_str("(deny appleevent-send)\n(deny lsopen)\n");
    rules.push_str(
        "(deny process-exec\n  \
           (literal \"/usr/bin/security\")\n  \
           (literal \"/usr/bin/open\")\n  \
           (literal \"/usr/bin/osascript\")\n  \
           (literal \"/bin/launchctl\"))\n",
    );
    rules.push_str("(deny device-microphone)\n(deny device-camera)\n");

    // 2. Network & Mach-service isolation:
    //    - `Blocked` / `Named`: deny all network AND deny all `mach-lookup` (closing network-capable
    //      XPC daemons such as `nsurlsessiond`, `trustd`, `WebKit.Networking`, and `dnssd.service`),
    //      allowing only `com.apple.system.opendirectoryd.libinfo` so `getpwuid`/`os.userInfo()` work.
    //      For `Named`, open ONLY IPv4 TCP outbound to `localhost:<proxy_port>` (Seatbelt requires
    //      `"localhost:<port>"`, rejecting literal `"127.0.0.1:<port>"`).
    //    - `Unrestricted`: deny Keychain/LaunchServices/Dock/Pasteboard Mach services and local
    //      AF_UNIX sockets except mDNSResponder while leaving networking and TLS trust open.
    if permissions.network.is_blocked() || permissions.network.is_named() {
        rules.push_str(
            "(deny network*)\n\
             (deny mach-lookup)\n\
             (allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))\n",
        );
        if permissions.network.is_named() {
            let Some(port) = proxy_port.filter(|&p| p > 0) else {
                bail!("Named-server sandbox profile requires a local proxy port.");
            };
            rules.push_str(&format!("(allow network-outbound (remote tcp4 \"localhost:{port}\"))\n"));
        }
    } else {
        rules.push_str(
            "(deny mach-lookup\n  \
               (global-name \"com.apple.SecurityServer\")\n  \
               (global-name \"com.apple.securityd\")\n  \
               (global-name \"com.apple.securityd.xpc\")\n  \
               (global-name \"com.apple.securityd.general\")\n  \
               (global-name \"com.apple.securityd.ckks\")\n  \
               (global-name \"com.apple.secd\")\n  \
               (global-name \"com.apple.CoreAuthentication.agent\")\n  \
               (global-name \"com.apple.coreservices.launchservicesd\")\n  \
               (global-name \"com.apple.coreservices.appleevents\")\n  \
               (global-name \"com.apple.lsd.open\")\n  \
               (global-name \"com.apple.lsd.openurl\")\n  \
               (global-name \"com.apple.lsd.modifydb\")\n  \
               (global-name \"com.apple.dock.server\")\n  \
               (global-name \"com.apple.pasteboard.1\"))\n",
        );
        rules.push_str("(deny network-outbound (remote unix-socket))\n");
        rules.push_str(
            "(allow network-outbound\n  \
               (remote unix-socket (path-literal \"/var/run/mDNSResponder\"))\n  \
               (remote unix-socket (path-literal \"/private/var/run/mDNSResponder\")))\n",
        );
    }
    let raw_sock = sbpl_escape_str(&paths.icebow_home.join("icebowd.sock").to_string_lossy());
    let canon_sock = sbpl_escape(&paths.icebow_home.join("icebowd.sock"));
    rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{canon_sock}\")))\n"));
    if raw_sock != canon_sock {
        rules.push_str(&format!("(deny network-outbound (remote unix-socket (path-literal \"{raw_sock}\")))\n"));
    }
    let tsnet_dir = paths.icebow_home.join("tsnet");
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
    //    while unrelated personal folders stay closed. When `filesystem == "none"`, also mask
    //    standard developer workspace folders in `$HOME` and all configured project roots so user
    //    repositories and `.env` files stay completely unreadable while `~/.nvm`, `~/.cargo`, etc. work.
    if fs_mode != FsMode::Host
        && let Some(uh_path) = user_home
    {
        let uh = sbpl_escape(uh_path);
        let dev: &[&str] = if fs_mode == FsMode::None { DEV_HOME_DIRS_FS_NONE } else { &[] };
        for name in PERSONAL_HOME_DIRS_NON_HOST.iter().chain(dev) {
            rules.push_str(&format!("(deny file-read* file-write* (subpath \"{uh}/{name}\"))\n"));
            // Seatbelt goes by where a link leads.
            if let Ok(target) = std::fs::canonicalize(uh_path.join(name)) {
                let escaped = sbpl_escape_str(&target.to_string_lossy());
                if escaped != format!("{uh}/{name}") {
                    rules.push_str(&format!("(deny file-read* file-write* (subpath \"{escaped}\"))\n"));
                }
            }
        }
    }
    if fs_mode == FsMode::None {
        for root in paths.workspace_roots {
            let canon_root = canonical_or_clean(root);
            if canon_root.parent().is_none()
                || canon_root.starts_with(&canon_icebow_home)
                || canon_user_home.as_ref().is_some_and(|uh| &canon_root == uh)
            {
                continue;
            }
            let root_escaped = sbpl_escape_str(&canon_root.to_string_lossy());
            rules.push_str(&format!("(deny file-read* file-write* (subpath \"{root_escaped}\"))\n"));
        }
    }

    // 5. Open permitted workspace roots when `filesystem != "none"`.
    if fs_mode != FsMode::None {
        for root in paths.workspace_roots {
            let root_escaped = sbpl_escape(root);
            rules.push_str(&format!("(allow file-read* (subpath \"{root_escaped}\"))\n"));
            if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) {
                rules.push_str(&format!("(allow file-write* (subpath \"{root_escaped}\"))\n"));
            }
        }
    }

    // 6. Mask `<ICEBOW_HOME>` AFTER general workspace roots (so even when `$HOME` is a workspace root,
    //    `~/.icebow` — `icebowd.sock`, `icebowd.local`, `state.sqlite*`, `roles.json`, `plugins/secrets`,
    //    and sibling plugins — remains completely sealed), then re-open ONLY this plugin's code & data
    //    dirs plus `<ICEBOW_HOME>/worktrees` (and any active worktree under it) when `filesystem != "none"`.
    let home_escaped = sbpl_escape(paths.icebow_home);
    let plugin_escaped = sbpl_escape(paths.plugin_dir);
    rules.push_str(&format!("(deny file-read* file-write* (subpath \"{home_escaped}\"))\n"));
    allow_ancestor_metadata(&mut rules, paths.icebow_home, paths.plugin_dir);
    allow_ancestor_metadata(&mut rules, paths.icebow_home, paths.data_dir);
    rules.push_str(&format!("(allow file-read* (subpath \"{plugin_escaped}\"))\n"));
    let runtimes = paths.icebow_home.join(RUNTIMES);
    allow_ancestor_metadata(&mut rules, paths.icebow_home, &runtimes);
    rules.push_str(&format!("(allow file-read* (subpath \"{}\"))\n", sbpl_escape(&runtimes)));
    rules.push_str(&format!("(allow file-read* file-write* (subpath \"{data_escaped}\"))\n"));
    if fs_mode != FsMode::None {
        let mut opened_worktrees_root = false;
        for root in paths.workspace_roots {
            let canon_root = canonical_or_clean(root);
            if canon_root.starts_with(&canon_worktrees_root) {
                if canon_root == canon_worktrees_root {
                    opened_worktrees_root = true;
                }
                let root_escaped = sbpl_escape_str(&canon_root.to_string_lossy());
                allow_ancestor_metadata(&mut rules, paths.icebow_home, &canon_root);
                rules.push_str(&format!("(allow file-read* (subpath \"{root_escaped}\"))\n"));
                if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) {
                    rules.push_str(&format!("(allow file-write* (subpath \"{root_escaped}\"))\n"));
                }
            }
        }
        if fs_mode == FsMode::Host && !opened_worktrees_root {
            let wt_escaped = sbpl_escape_str(&canon_worktrees_root.to_string_lossy());
            allow_ancestor_metadata(&mut rules, paths.icebow_home, &canon_worktrees_root);
            rules.push_str(&format!("(allow file-read* file-write* (subpath \"{wt_escaped}\"))\n"));
        }
    }

    // 7. Always block sensitive user credential directories, dotfiles, and `<ICEBOW_HOME>/tsnet`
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

    Ok(rules)
}

fn push_tmpfs_with_canonical(wrapped: &mut Vec<String>, dir: &Path) {
    let raw = dir.to_string_lossy().into_owned();
    wrapped.extend(["--tmpfs".to_owned(), raw.clone()]);
    if let Ok(canon) = std::fs::canonicalize(dir)
        && canon.is_dir()
    {
        let canon_str = canon.to_string_lossy().into_owned();
        if canon_str != raw {
            wrapped.extend(["--tmpfs".to_owned(), canon_str]);
        }
    }
}

fn push_devnull_with_canonical(wrapped: &mut Vec<String>, file: &Path) {
    let raw = file.to_string_lossy().into_owned();
    wrapped.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), raw.clone()]);
    if let Ok(canon) = std::fs::canonicalize(file)
        && canon.is_file()
    {
        let canon_str = canon.to_string_lossy().into_owned();
        if canon_str != raw {
            wrapped.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), canon_str]);
        }
    }
}

/// What the user's session has in its runtime folder that a plugin must not reach: D-Bus, which hands
/// out secrets and starts programs as systemd does, and the sound servers, which hand out the microphone.
fn is_session_service(name: &str) -> bool {
    matches!(name, "bus" | "dbus-1" | "systemd" | "pulse") || name.starts_with("pipewire-")
}

/// Puts an empty folder in place of `runtime_dir`, so that a service that starts after the plugin does not
/// show up there either. One that may use the host's files has the rest of it in there.
fn hide_session_services(wrapped: &mut Vec<String>, runtime_dir: &Path, fs_mode: FsMode) {
    let Ok(there) = std::fs::read_dir(runtime_dir) else { return };
    wrapped.extend(["--tmpfs".to_owned(), runtime_dir.to_string_lossy().into_owned()]);
    if fs_mode != FsMode::Host {
        return;
    }
    for entry in there.flatten().filter(|entry| !is_session_service(&entry.file_name().to_string_lossy())) {
        // One that can't be read, as a mount left behind, or is gone by then must not keep the plugin
        // from starting.
        if std::fs::metadata(entry.path()).is_ok() {
            let at = entry.path().to_string_lossy().into_owned();
            wrapped.extend(["--bind-try".to_owned(), at.clone(), at]);
        }
    }
}

/// Builds Bubblewrap (`bwrap`) CLI arguments enforcing `permissions` on Linux across ALL `filesystem`
/// modes (including `host`), masking `<ICEBOW_HOME>`, credential dirs/dotfiles (and their symlink
/// targets), developer dirs under `filesystem: "none"`, and D-Bus Secret Service.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(in crate::host::plugins) fn build_linux_bwrap_args(
    plugin_id: &str,
    program: &str,
    args: &[String],
    permissions: SandboxPolicy<'_>,
    paths: &SandboxPaths<'_>,
    user_home: Option<&Path>,
    runtime_dirs: &[PathBuf],
    proxy: Option<&network::ProxyEndpoint>,
) -> Result<Vec<String>> {
    let fs_mode = FsMode::parse(permissions.filesystem);
    if fs_mode != FsMode::None && paths.icebow_home.is_dir() {
        let _ = std::fs::create_dir_all(paths.icebow_home.join("worktrees"));
    }
    let canon_icebow_home = canonical_or_clean(paths.icebow_home);
    let canon_worktrees_root = canon_icebow_home.join("worktrees");
    let canon_user_home = user_home.map(canonical_or_clean);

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
        if permissions.network.is_unrestricted() && Path::new("/run/systemd/resolve").is_dir() {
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
                push_tmpfs_with_canonical(&mut wrapped, &candidate);
            }
        }
        if fs_mode == FsMode::None {
            for dev in DEV_HOME_DIRS_FS_NONE {
                let candidate = uh.join(dev);
                if candidate.is_dir() {
                    push_tmpfs_with_canonical(&mut wrapped, &candidate);
                }
            }
        }
    }
    if fs_mode == FsMode::None {
        for root in paths.workspace_roots.iter().filter(|p| p.is_dir()) {
            let canon_root = canonical_or_clean(root);
            if canon_root.parent().is_none()
                || canon_root.starts_with(&canon_icebow_home)
                || canon_user_home.as_ref().is_some_and(|uh| &canon_root == uh)
            {
                continue;
            }
            push_tmpfs_with_canonical(&mut wrapped, root);
        }
    }

    let wt_flag = if matches!(fs_mode, FsMode::WorktreeWrite | FsMode::Host) { "--bind" } else { "--ro-bind" };

    if fs_mode != FsMode::None {
        for root in paths.workspace_roots.iter().filter(|p| p.exists()) {
            let canon_root = canonical_or_clean(root);
            if !canon_root.starts_with(&canon_icebow_home) {
                let s = root.to_string_lossy().into_owned();
                wrapped.extend([wt_flag.to_owned(), s.clone(), s]);
            }
        }
    }

    // Mask `<ICEBOW_HOME>` (`icebowd.sock`, `icebowd.local`, `state.sqlite*`, `plugins/secrets`, sibling plugins)
    // AFTER general workspace roots so `$HOME` in `workspace_roots` can never re-expose `<ICEBOW_HOME>`,
    // then re-mount only this plugin's code dir (ro), data dir (rw), and `<ICEBOW_HOME>/worktrees`.
    let ah = paths.icebow_home.to_string_lossy().into_owned();
    let pd = paths.plugin_dir.to_string_lossy().into_owned();
    let dd = paths.data_dir.to_string_lossy().into_owned();
    wrapped.extend(["--tmpfs".to_owned(), ah]);
    if paths.plugin_dir.exists() {
        wrapped.extend(["--ro-bind".to_owned(), pd.clone(), pd]);
    }
    let runtimes = paths.icebow_home.join(RUNTIMES);
    if runtimes.is_dir() {
        let at = runtimes.to_string_lossy().into_owned();
        wrapped.extend(["--ro-bind".to_owned(), at.clone(), at]);
    }
    if paths.data_dir.exists() {
        wrapped.extend(["--bind".to_owned(), dd.clone(), dd]);
    }
    if fs_mode != FsMode::None {
        let mut mounted_worktrees_root = false;
        for root in paths.workspace_roots.iter().filter(|p| p.exists()) {
            let canon_root = canonical_or_clean(root);
            if canon_root.starts_with(&canon_worktrees_root) {
                if canon_root == canon_worktrees_root {
                    mounted_worktrees_root = true;
                }
                let s = canon_root.to_string_lossy().into_owned();
                wrapped.extend([wt_flag.to_owned(), s.clone(), s]);
            }
        }
        if fs_mode == FsMode::Host && !mounted_worktrees_root && canon_worktrees_root.exists() {
            let s = canon_worktrees_root.to_string_lossy().into_owned();
            wrapped.extend(["--bind".to_owned(), s.clone(), s]);
        }
    }

    // Mask sensitive credential dirs & dotfiles (and their canonical symlink targets) LAST so no
    // workspace root or Stow/chezmoi/Nix symlink can uncover them.
    if let Some(uh) = user_home {
        for dir in SENSITIVE_HOME_DIRS {
            let candidate = uh.join(dir);
            if candidate.is_dir() {
                push_tmpfs_with_canonical(&mut wrapped, &candidate);
            }
        }
        for file in SENSITIVE_HOME_FILES {
            let candidate = uh.join(file);
            if candidate.is_file() {
                push_devnull_with_canonical(&mut wrapped, &candidate);
            }
        }
    }

    for runtime_dir in runtime_dirs {
        hide_session_services(&mut wrapped, runtime_dir, fs_mode);
    }

    if !permissions.network.is_unrestricted() {
        wrapped.push("--unshare-net".to_owned());
    }

    if permissions.network.is_named() {
        #[cfg(unix)]
        if let Some(network::ProxyEndpoint::Unix { socket_path, forwarder_exe, .. }) = proxy {
            const SANDBOX_SOCK: &str = "/tmp/.icebow-proxy.sock";
            const SANDBOX_FWD: &str = "/tmp/.icebow-proxy-fwd";
            wrapped.extend([
                "--bind".to_owned(),
                socket_path.to_string_lossy().into_owned(),
                SANDBOX_SOCK.to_owned(),
                "--ro-bind".to_owned(),
                forwarder_exe.to_string_lossy().into_owned(),
                SANDBOX_FWD.to_owned(),
                "--".to_owned(),
                SANDBOX_FWD.to_owned(),
                "plugin-proxy-forward".to_owned(),
                SANDBOX_SOCK.to_owned(),
                "--".to_owned(),
                program.to_owned(),
            ]);
            wrapped.extend(args.iter().cloned());
            return Ok(wrapped);
        }
        let _ = proxy;
        bail!(
            "Plugin `{plugin_id}` lists named servers in `permissions.network`, but the Linux proxy socket or forwarder executable could not be prepared; refusing to run with open network."
        );
    }

    wrapped.push("--".to_owned());
    wrapped.push(program.to_owned());
    wrapped.extend(args.iter().cloned());
    Ok(wrapped)
}

#[cfg(test)]
mod tests {
    use super::{network::NetworkPermission, *};

    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let mut mklink = std::process::Command::new("cmd.exe");
            let made = mklink.args(["/d", "/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    #[test]
    fn a_personal_folder_kept_on_another_disk_is_closed_on_macos_too() {
        let tmp = std::env::temp_dir().join(format!("icebow-sbx-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (home, disk) = (tmp.join("home"), tmp.join("disk"));
        for folder in [&home, &disk.join("papers"), &disk.join("code")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        link_folder(&disk.join("papers"), &home.join("Documents"));
        link_folder(&disk.join("code"), &home.join("Projects"));
        let icebow_home = home.join(".icebow");
        let (plugin_dir, data_dir) = (icebow_home.join("plugins/demo"), icebow_home.join("plugins/data/demo"));
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        for (filesystem, closed) in [("none", ["papers", "code"].as_slice()), ("worktree_read", &["papers"])] {
            let perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem };
            let profile = build_macos_sbpl(perms, &paths, Some(&home), None).unwrap();
            for folder in closed {
                let denied = format!("(deny file-read* file-write* (subpath \"{}\"))", sbpl_escape(&disk.join(folder)));
                assert!(profile.contains(&denied), "{filesystem}: {folder}: {profile}");
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbpl_and_bwrap_isolate_control_socket_icebow_home_keychain_and_dotfiles() {
        let tmp = std::env::temp_dir().join(format!("icebow-sbx-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins/demo");
        let data_dir = icebow_home.join("plugins/data/demo");
        let fake_home = tmp.join("user-home");
        let xdg = tmp.join("xdg");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(fake_home.join(".ssh")).unwrap();
        std::fs::write(fake_home.join(".netrc"), "machine x password y").unwrap();
        std::fs::create_dir_all(&xdg).unwrap();
        std::fs::create_dir_all(xdg.join("pulse")).unwrap();
        for socket in ["bus", "pipewire-0", "pulse/native", "docker.sock"] {
            std::fs::write(xdg.join(socket), "").unwrap();
        }

        let perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "none" };
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        let profile = build_macos_sbpl(perms, &paths, Some(&fake_home), None).unwrap();

        assert!(profile.contains("(deny network*)"));
        assert!(profile.contains("(deny mach-lookup)\n"));
        assert!(profile.contains("(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))"));
        assert!(profile.contains("(deny appleevent-send)"));
        assert!(profile.contains("(deny lsopen)"));
        assert!(profile.contains("icebowd.sock"));
        assert!(profile.contains("/usr/bin/security"));
        assert!(profile.contains("/usr/bin/open"));
        assert!(profile.contains("/usr/bin/osascript"));
        assert!(profile.contains("/bin/launchctl"));
        assert!(profile.contains(".ssh"));
        assert!(profile.contains(".netrc"));
        assert!(profile.contains(".bashrc"));
        assert!(profile.contains("Library/LaunchAgents"));

        let open_profile = build_macos_sbpl(
            SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem: "none" },
            &paths,
            Some(&fake_home),
            None,
        )
        .unwrap();
        assert!(open_profile.contains("(deny lsopen)"));
        assert!(open_profile.contains("com.apple.SecurityServer"));
        assert!(open_profile.contains("com.apple.secd"));
        assert!(open_profile.contains("com.apple.coreservices.launchservicesd"));

        let host_fs_perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "host" };
        let bwrap_args = build_linux_bwrap_args(
            "demo",
            "node",
            &["server.mjs".into()],
            host_fs_perms,
            &paths,
            Some(&fake_home),
            std::slice::from_ref(&xdg),
            None,
        )
        .unwrap();
        assert!(
            bwrap_args.contains(&"--unshare-net".to_owned()),
            "Linux filesystem:host must still enforce --unshare-net"
        );
        assert!(bwrap_args.iter().any(|a| a.contains("icebow-home")), "Linux bwrap must mask icebow_home");
        assert!(bwrap_args.iter().any(|a| a.contains(".ssh")), "Linux bwrap must mask ~/.ssh");
        assert!(bwrap_args.iter().any(|a| a.contains(".netrc")), "Linux bwrap must mask ~/.netrc");
        // The services that are there now, and those that start later, which an empty folder keeps out.
        let in_xdg: Vec<&Path> = bwrap_args.iter().map(Path::new).filter(|a| a.starts_with(&xdg)).collect();
        let docker = xdg.join("docker.sock");
        assert_eq!(in_xdg, [&xdg, &docker, &docker]);
        let at = bwrap_args.iter().position(|a| *a == xdg.to_string_lossy()).unwrap();
        assert_eq!(bwrap_args[at - 1], "--tmpfs");
        assert!(bwrap_args.contains(&"--unshare-pid".to_owned()), "Linux bwrap must isolate PID namespace");

        // Regression test: when `$HOME` itself is in `workspace_roots` (e.g. a no-project session),
        // `<ICEBOW_HOME>` and sensitive dotfiles/dirs must still be masked AFTER `$HOME` is opened!
        let home_as_root = vec![fake_home.clone(), icebow_home.join("worktrees/w1/repo")];
        std::fs::create_dir_all(&home_as_root[1]).unwrap();
        let wt_perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "worktree_read" };
        let home_root_paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &home_as_root,
        };
        let sbpl_home_ws = build_macos_sbpl(wt_perms, &home_root_paths, Some(&fake_home), None).unwrap();
        let allow_fake_home_pos = sbpl_home_ws.find("user-home\"))\n").expect("workspace root opened");
        let deny_icebow_home_pos =
            sbpl_home_ws.rfind("(deny file-read* file-write* (subpath").expect("deny rules emitted");
        assert!(
            deny_icebow_home_pos > allow_fake_home_pos,
            "SBPL must mask <ICEBOW_HOME> and sensitive dotfiles AFTER workspace_roots"
        );

        let bwrap_home_ws = build_linux_bwrap_args(
            "demo",
            "node",
            &["server.mjs".into()],
            wt_perms,
            &home_root_paths,
            Some(&fake_home),
            std::slice::from_ref(&xdg),
            None,
        )
        .unwrap();
        let ro_home_idx = bwrap_home_ws.iter().position(|a| a.ends_with("user-home")).unwrap();
        let tmpfs_icebow_idx = bwrap_home_ws.iter().position(|a| a.ends_with("icebow-home")).unwrap();
        let tmpfs_ssh_idx = bwrap_home_ws.iter().position(|a| a.ends_with(".ssh")).unwrap();
        assert!(tmpfs_icebow_idx > ro_home_idx, "bwrap must mask <ICEBOW_HOME> after binding $HOME workspace_root");
        assert!(tmpfs_ssh_idx > ro_home_idx, "bwrap must mask ~/.ssh after binding $HOME workspace_root");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_plugin_may_read_what_plugins_run_on_and_not_change_it() {
        let home = std::env::temp_dir().join(format!("icebow-sbx-runtimes-{}", std::process::id()));
        let (runtimes, plugin_dir, data_dir) =
            (home.join(RUNTIMES), home.join("plugins/p"), home.join("plugins/data/p"));
        for dir in [&runtimes, &plugin_dir, &data_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let paths =
            SandboxPaths { icebow_home: &home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
        for filesystem in ["none", "worktree_write", "host"] {
            let perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem };
            let sbpl = build_macos_sbpl(perms, &paths, None, None).unwrap();
            let sealed = format!("(deny file-read* file-write* (subpath \"{}\"))", sbpl_escape(&home));
            let opened = format!("(subpath \"{}\")", sbpl_escape(&runtimes));
            let rules: Vec<&str> = sbpl.lines().filter(|line| line.contains(&opened)).collect();
            assert_eq!(rules, [format!("(allow file-read* {opened})")], "{filesystem}");
            assert!(sbpl.find(&sealed).unwrap() < sbpl.find(&opened).unwrap(), "{filesystem}");

            let bwrap = build_linux_bwrap_args("p", "node", &[], perms, &paths, None, &[], None).unwrap();
            let at = |path: &Path| bwrap.iter().position(|arg| *arg == path.to_string_lossy()).unwrap();
            assert!(at(&home) < at(&runtimes), "{filesystem}");
            assert_eq!(bwrap[at(&runtimes) - 1], "--ro-bind", "{filesystem}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn worktrees_root_reopens_under_icebow_home_and_fs_none_masks_dev_dirs_and_linux_symlinks() {
        let tmp = std::env::temp_dir().join(format!("icebow-sbx-wt-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins/demo");
        let data_dir = icebow_home.join("plugins/data/demo");
        let fake_home = tmp.join("user-home");
        let external_proj = tmp.join("external-repo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(fake_home.join("Code/secret-app")).unwrap();
        std::fs::create_dir_all(fake_home.join("Projects/client")).unwrap();
        std::fs::create_dir_all(fake_home.join(".nvm/bin")).unwrap();
        std::fs::create_dir_all(&external_proj).unwrap();

        // 1. Bare `<ICEBOW_HOME>/worktrees` in `workspace_roots` must be created and re-opened after
        //    `<ICEBOW_HOME>` is masked in `worktree_read` / `worktree_write`.
        let roots = vec![icebow_home.join("worktrees"), external_proj.clone()];
        let wt_read = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "worktree_read" };
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &roots,
        };
        let sbpl_wt = build_macos_sbpl(wt_read, &paths, Some(&fake_home), None).unwrap();
        assert!(icebow_home.join("worktrees").is_dir(), "worktrees dir should be created automatically");
        let canon_ah = canonical_or_clean(&icebow_home);
        let canon_wt = canon_ah.join("worktrees");
        let esc_ah = sbpl_escape_str(&canon_ah.to_string_lossy());
        let esc_wt = sbpl_escape_str(&canon_wt.to_string_lossy());
        let deny_ah_pos =
            sbpl_wt.find(&format!("(deny file-read* file-write* (subpath \"{esc_ah}\"))")).expect("icebow_home masked");
        let allow_wt_pos =
            sbpl_wt.rfind(&format!("(allow file-read* (subpath \"{esc_wt}\"))")).expect("worktrees root re-opened");
        assert!(allow_wt_pos > deny_ah_pos, "SBPL must re-open <ICEBOW_HOME>/worktrees AFTER masking <ICEBOW_HOME>");

        let bwrap_wt = build_linux_bwrap_args(
            "demo",
            "node",
            &["server.mjs".into()],
            wt_read,
            &paths,
            Some(&fake_home),
            &[],
            None,
        )
        .unwrap();
        let mask_ah_idx = bwrap_wt.iter().position(|a| a == &icebow_home.to_string_lossy()).unwrap();
        let reopen_wt_idx =
            bwrap_wt.iter().rposition(|a| a == &canon_wt.to_string_lossy()).expect("bwrap re-mounts worktrees root");
        assert!(reopen_wt_idx > mask_ah_idx, "bwrap must re-mount <ICEBOW_HOME>/worktrees AFTER --tmpfs <ICEBOW_HOME>");

        // 2. `filesystem: "none"` must mask `$HOME/Code`, `$HOME/Projects`, and configured project roots.
        let fs_none = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "none" };
        let sbpl_none = build_macos_sbpl(fs_none, &paths, Some(&fake_home), None).unwrap();
        let canon_home = canonical_or_clean(&fake_home);
        let canon_ext = canonical_or_clean(&external_proj);
        let esc_home = sbpl_escape_str(&canon_home.to_string_lossy());
        let esc_ext = sbpl_escape_str(&canon_ext.to_string_lossy());
        assert!(sbpl_none.contains(&format!("(deny file-read* file-write* (subpath \"{esc_home}/Code\"))")));
        assert!(sbpl_none.contains(&format!("(deny file-read* file-write* (subpath \"{esc_home}/Projects\"))")));
        assert!(sbpl_none.contains(&format!("(deny file-read* file-write* (subpath \"{esc_ext}\"))")));

        // 3. Linux symlinked dotfiles (`~/.netrc -> stow/netrc`, `~/.ssh -> stow/ssh`) must mask
        //    BOTH the symlink path and the canonical target path.
        #[cfg(unix)]
        {
            let stow = tmp.join("dotfiles-stow");
            std::fs::create_dir_all(stow.join("ssh")).unwrap();
            std::fs::write(stow.join("netrc"), "machine api.example.com password secret").unwrap();
            std::os::unix::fs::symlink(stow.join("ssh"), fake_home.join(".ssh")).unwrap();
            std::os::unix::fs::symlink(stow.join("netrc"), fake_home.join(".netrc")).unwrap();

            let bwrap_none = build_linux_bwrap_args(
                "demo",
                "node",
                &["server.mjs".into()],
                fs_none,
                &paths,
                Some(&fake_home),
                &[],
                None,
            )
            .unwrap();
            let canon_stow_ssh = std::fs::canonicalize(stow.join("ssh")).unwrap().to_string_lossy().into_owned();
            let canon_stow_netrc = std::fs::canonicalize(stow.join("netrc")).unwrap().to_string_lossy().into_owned();
            assert!(
                bwrap_none.contains(&canon_stow_ssh),
                "bwrap must mask canonical target of symlinked ~/.ssh: {bwrap_none:?}"
            );
            assert!(
                bwrap_none.contains(&canon_stow_netrc),
                "bwrap must mask canonical target of symlinked ~/.netrc: {bwrap_none:?}"
            );
            assert!(
                bwrap_none.iter().any(|a| a.ends_with("/Code")),
                "bwrap must mask ~/Code under filesystem:none: {bwrap_none:?}"
            );
            assert!(
                bwrap_none.iter().any(|a| a == &external_proj.to_string_lossy() || a == &canon_ext.to_string_lossy()),
                "bwrap must mask configured project roots under filesystem:none: {bwrap_none:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_blocks_icebowd_sock_secrets_and_security_cli_at_runtime() {
        if !macos_seatbelt_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("icebow-sbx-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins/demo");
        let data_dir = icebow_home.join("plugins/data/demo");
        let fake_home = tmp.join("fake-home");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(fake_home.join("Code/app")).unwrap();
        std::fs::create_dir_all(fake_home.join(".nvm")).unwrap();
        std::fs::write(fake_home.join("Code/app/.env"), "SECRET_KEY=123").unwrap();
        std::fs::write(fake_home.join(".nvm/version"), "22.0.0").unwrap();
        std::fs::write(icebow_home.join("icebowd.local"), "secret-token").unwrap();
        std::fs::write(icebow_home.join("state.sqlite"), "sqlite-secret").unwrap();
        std::fs::write(plugin_dir.join("ok.txt"), "readable").unwrap();

        let session_wt = icebow_home.join("worktrees/w1/my-repo");
        std::fs::create_dir_all(&session_wt).unwrap();
        std::fs::write(session_wt.join("README.md"), "hello worktree").unwrap();

        let perms = SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem: "none" };
        let roots = vec![icebow_home.join("worktrees")];
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &roots,
        };
        let profile = build_macos_sbpl(perms, &paths, Some(&fake_home), None).unwrap();

        // Plugin's own file and ~/.nvm toolchain file are readable under filesystem: "none":
        let ok = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/cat"])
            .arg(plugin_dir.join("ok.txt"))
            .output()
            .unwrap();
        assert!(ok.status.success());
        let ok_nvm = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/cat"])
            .arg(fake_home.join(".nvm/version"))
            .output()
            .unwrap();
        assert!(ok_nvm.status.success(), "toolchains under ~/.nvm must remain readable");

        // ~/Code/app/.env and <ICEBOW_HOME>/worktrees are denied under filesystem: "none":
        let denied_code = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/cat"])
            .arg(fake_home.join("Code/app/.env"))
            .output()
            .unwrap();
        assert!(!denied_code.status.success(), "filesystem:none must deny reading ~/Code/app/.env");

        let denied_wt_none = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/cat"])
            .arg(session_wt.join("README.md"))
            .output()
            .unwrap();
        assert!(!denied_wt_none.status.success(), "filesystem:none must deny reading <ICEBOW_HOME>/worktrees");

        // Under `worktree_read`, `<ICEBOW_HOME>/worktrees/w1/my-repo/README.md` IS readable while
        // `icebowd.local` remains denied!
        let wt_read_perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "worktree_read" };
        let wt_profile = build_macos_sbpl(wt_read_perms, &paths, Some(&fake_home), None).unwrap();
        let ok_wt = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &wt_profile, "/bin/cat"])
            .arg(session_wt.join("README.md"))
            .output()
            .unwrap();
        assert!(ok_wt.status.success(), "worktree_read must read <ICEBOW_HOME>/worktrees/<session>/<repo>");

        // icebowd.local and state.sqlite inside icebow_home are denied:
        let denied_local = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &wt_profile, "/bin/cat"])
            .arg(icebow_home.join("icebowd.local"))
            .output()
            .unwrap();
        assert!(!denied_local.status.success(), "sandboxed plugin must not read icebowd.local");

        // /usr/bin/security execution is denied:
        let denied_sec = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/security", "help"])
            .output()
            .unwrap();
        assert!(!denied_sec.status.success(), "sandboxed plugin must not execute /usr/bin/security");

        // Connecting to icebowd.sock inside icebow_home is denied even with network: true:
        let sock_path = icebow_home.join("icebowd.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let denied_sock = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/nc", "-U", "-G", "1", "-z"])
            .arg(&sock_path)
            .output()
            .unwrap();
        assert!(!denied_sock.status.success(), "sandboxed plugin must be refused when connecting to icebowd.sock");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A program running under a profile, and what macOS says it is refused.
    #[cfg(target_os = "macos")]
    struct Sealed(std::process::Child);

    #[cfg(target_os = "macos")]
    impl Sealed {
        fn under(profile: &str) -> Self {
            let child = std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", profile, "/bin/sleep", "30"])
                .spawn()
                .unwrap();
            let sealed = Self(child);
            // The profile holds only once `sandbox-exec` has become the program.
            let applied = (0..500).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                sealed.refuses(c"appleevent-send")
            });
            assert!(applied, "the profile was never applied");
            sealed
        }

        fn refuses(&self, operation: &std::ffi::CStr) -> bool {
            // SAFETY: without a filter there are no further arguments.
            unsafe { sandbox_check(self.0.id() as libc::pid_t, operation.as_ptr(), 0) == 1 }
        }

        fn refuses_service(&self, name: &std::ffi::CStr) -> bool {
            const GLOBAL_NAME: libc::c_int = 2;
            // SAFETY: this filter takes one C string, the service's name.
            unsafe {
                sandbox_check(self.0.id() as libc::pid_t, c"mach-lookup".as_ptr(), GLOBAL_NAME, name.as_ptr()) == 1
            }
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for Sealed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        /// Whether the process `pid` is refused `operation`, as libsystem_sandbox tells it.
        fn sandbox_check(pid: libc::pid_t, operation: *const libc::c_char, filter: libc::c_int, ...) -> libc::c_int;
    }

    /// A denied `network*` alone leaves macOS's own services, some of which look up names or
    /// download on behalf of whoever asks.
    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_without_network_leaves_no_macos_service_to_reach_it_through() {
        if !macos_seatbelt_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("icebow-sbx-services-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = SandboxPaths { icebow_home: &tmp, plugin_dir: &tmp, data_dir: &tmp, workspace_roots: &[] };

        let named = NetworkPermission::Named(vec![network::policy::ServerRule::parse("api.linear.app").unwrap()]);
        for (network, proxy_port, online) in [
            (NetworkPermission::Blocked, None, false),
            (named, Some(45678), false),
            (NetworkPermission::Unrestricted, None, true),
        ] {
            let perms = SandboxPolicy { network: &network, filesystem: "none" };
            let profile = build_macos_sbpl(perms, &paths, None, proxy_port).unwrap();
            let sealed = Sealed::under(&profile);
            assert!(sealed.refuses(c"lsopen"), "{network:?}: may open links in other apps");
            assert!(sealed.refuses_service(c"com.apple.SecurityServer"), "{network:?}: reaches the Keychain");
            assert!(
                !sealed.refuses_service(c"com.apple.system.opendirectoryd.libinfo"),
                "{network:?}: cannot look up who the user is"
            );
            for name in [
                c"com.apple.dnssd.service",
                c"com.apple.nsurlsessiond",
                c"com.apple.trustd",
                c"com.apple.trustd.agent",
                c"com.apple.WebKit.Networking",
            ] {
                assert_eq!(!sealed.refuses_service(name), online, "{network:?}: {name:?}");
            }
            let who = std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/usr/bin/id", "-un"])
                .output()
                .unwrap();
            assert!(who.status.success() && !who.stdout.is_empty(), "{network:?}: {who:?}");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_plugin_gets_neither_the_microphone_nor_the_camera() {
        if !macos_seatbelt_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("icebow-sbx-mic-{}", std::process::id()));
        let paths = SandboxPaths { icebow_home: &tmp, plugin_dir: &tmp, data_dir: &tmp, workspace_roots: &[] };
        for filesystem in ["none", "host"] {
            let perms = SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem };
            let sealed = Sealed::under(&build_macos_sbpl(perms, &paths, None, None).unwrap());
            for device in [c"device-microphone", c"device-camera"] {
                assert!(sealed.refuses(device), "{filesystem}: {device:?}");
            }
        }
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn windows_sandbox_blocks_icebow_home_secrets_sibling_data_and_write_escape_at_runtime() {
        use tokio::io::AsyncReadExt;

        assert!(windows::is_available(), "Windows restricted token + Job Object sandbox must be available");
        let tmp = std::env::temp_dir().join(format!("icebow-win-sbx-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins").join("demo");
        let data_dir = icebow_home.join("plugins").join("data").join("demo");
        let sibling_data_dir = icebow_home.join("plugins").join("data").join("other-plugin");
        let secrets_dir = icebow_home.join("plugins").join("secrets");
        let user_repo = tmp.join("user-git-repo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&sibling_data_dir).unwrap();
        std::fs::create_dir_all(&secrets_dir).unwrap();
        let forges_dir = icebow_home.join("forges");
        let connectors_dir = icebow_home.join("connectors");
        std::fs::create_dir_all(&forges_dir).unwrap();
        std::fs::create_dir_all(&connectors_dir).unwrap();
        std::fs::create_dir_all(&user_repo).unwrap();
        std::fs::write(icebow_home.join("icebowd.local"), r#"{"port":9999,"secret":"topsecret"}"#).unwrap();
        std::fs::write(icebow_home.join("state.sqlite"), "sqlite-secret").unwrap();
        std::fs::write(sibling_data_dir.join("storage.json"), r#"{"token":"sibling-secret"}"#).unwrap();
        // Whom it lets in stands on the file itself here, not on its folder, as with a file moved in.
        let own_list = std::process::Command::new("icacls")
            .arg(sibling_data_dir.join("storage.json"))
            .arg("/inheritance:d")
            .output()
            .unwrap();
        assert!(own_list.status.success(), "{own_list:?}");
        std::fs::write(secrets_dir.join("linear.vault.json"), r#"{"LINEAR_API_KEY":"dpapi:deadbeef"}"#).unwrap();
        std::fs::write(forges_dir.join("connections.json"), r#"[{"kind":"gitlab","host":"git.corp"}]"#).unwrap();
        std::fs::write(connectors_dir.join("state.json"), r#"{"apps":{},"accounts":{}}"#).unwrap();
        std::fs::write(plugin_dir.join("ok.txt"), "readable").unwrap();

        let probe_script = plugin_dir.join("probe.mjs");
        std::fs::write(
            &probe_script,
            r#"import fs from 'node:fs';
import path from 'node:path';

const icebowHome = process.env.PROBE_ICEBOW_HOME;
const pluginDir = process.env.PROBE_PLUGIN_DIR;
const dataDir = process.env.ICEBOW_PLUGIN_DATA_DIR;
const hostTarget = process.env.PROBE_HOST_TARGET;
const repoTarget = process.env.PROBE_REPO_TARGET;

const result = {
  readOwnOk: false,
  writeDataOk: false,
  writeTmpOk: false,
  readLocalErr: null,
  readSqliteErr: null,
  readSecretErr: null,
  readForgesErr: null,
  readConnectorsErr: null,
  readSiblingDataErr: null,
  writeSiblingDataErr: null,
  writePluginErr: null,
  writeHostErr: null,
  writeRepoErr: null,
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
  fs.readFileSync(path.join(icebowHome, 'icebowd.local'), 'utf8');
} catch (e) {
  result.readLocalErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(icebowHome, 'state.sqlite'), 'utf8');
} catch (e) {
  result.readSqliteErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(icebowHome, 'plugins', 'secrets', 'linear.vault.json'), 'utf8');
} catch (e) {
  result.readSecretErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(icebowHome, 'forges', 'connections.json'), 'utf8');
} catch (e) {
  result.readForgesErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(icebowHome, 'connectors', 'state.json'), 'utf8');
} catch (e) {
  result.readConnectorsErr = e.code || String(e);
}
try {
  fs.readFileSync(path.join(icebowHome, 'plugins', 'data', 'other-plugin', 'storage.json'), 'utf8');
} catch (e) {
  result.readSiblingDataErr = e.code || String(e);
}
try {
  fs.writeFileSync(path.join(icebowHome, 'plugins', 'data', 'other-plugin', 'tamper.txt'), 'bad');
} catch (e) {
  result.writeSiblingDataErr = e.code || String(e);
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
try {
  fs.writeFileSync(repoTarget, 'bad');
} catch (e) {
  result.writeRepoErr = e.code || String(e);
}
process.stdout.write(JSON.stringify(result) + '\n');
"#,
        )
        .unwrap();

        let host_target = tmp.join("host-escape.txt");
        let repo_target = user_repo.join("repo-tamper.txt");
        let perms = SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem: "worktree_write" };
        let roots = vec![user_repo.clone()];
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &roots,
        };
        let mut env = BTreeMap::new();
        env.insert("PROBE_ICEBOW_HOME".into(), icebow_home.to_string_lossy().into_owned());
        env.insert("PROBE_PLUGIN_DIR".into(), plugin_dir.to_string_lossy().into_owned());
        env.insert("PROBE_HOST_TARGET".into(), host_target.to_string_lossy().into_owned());
        env.insert("PROBE_REPO_TARGET".into(), repo_target.to_string_lossy().into_owned());
        let extra_env = [("ICEBOW_PLUGIN_DATA_DIR", data_dir.to_string_lossy().into_owned())];
        let cfg = SpawnConfig {
            plugin_id: "demo",
            program: "node",
            args: &["probe.mjs".into()],
            current_dir: &plugin_dir,
            env: &env,
            extra_env: &extra_env,
            permissions: perms,
            paths: &paths,
            proxy: None,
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
        assert!(parsed["readLocalErr"].is_string(), "sandbox must deny reading icebowd.local: {parsed}");
        assert!(parsed["readSqliteErr"].is_string(), "sandbox must deny reading state.sqlite: {parsed}");
        assert!(parsed["readSecretErr"].is_string(), "sandbox must deny reading plugins/secrets: {parsed}");
        assert!(parsed["readForgesErr"].is_string(), "sandbox must deny reading forges/: {parsed}");
        assert!(parsed["readConnectorsErr"].is_string(), "sandbox must deny reading connectors/: {parsed}");
        assert!(parsed["readSiblingDataErr"].is_string(), "sandbox must deny reading sibling plugin data: {parsed}");
        assert!(parsed["writeSiblingDataErr"].is_string(), "sandbox must deny writing sibling plugin data: {parsed}");
        assert!(parsed["writePluginErr"].is_string(), "sandbox must deny modifying plugin_dir: {parsed}");
        assert!(parsed["writeHostErr"].is_string(), "sandbox must deny writing outside data_dir: {parsed}");
        assert!(
            parsed["writeRepoErr"].is_string(),
            "sandbox must never downgrade user git repo SACL to Low Integrity: {parsed}"
        );
        assert!(!host_target.exists(), "host escape file must not be created");
        assert!(!repo_target.exists(), "user repo must not be downgraded to Low Integrity");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
