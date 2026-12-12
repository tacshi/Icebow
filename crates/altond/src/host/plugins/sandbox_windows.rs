//! Native Windows OS-level plugin subprocess sandbox.
//!
//! Enforces kernel-backed isolation for subprocess and MCP plugins without requiring
//! Administrator privileges or external binaries:
//!
//! - **Low-Integrity Restricted Token:** Strips elevated groups and all privileges via
//!   `CreateRestrictedToken(DISABLE_MAX_PRIVILEGE | LUA_TOKEN)` and lowers the token's
//!   Mandatory Integrity Level to Low (`S-1-16-4096`). Windows Mandatory Integrity Control
//!   enforces `NO_WRITE_UP` globally: the plugin cannot modify host files, its own code
//!   folder, workspace files in read-only modes, Registry keys, or Medium-IL processes.
//! - **`<ALTON_HOME>` Mandatory Read/Write Sealing:** Labels sensitive `<ALTON_HOME>` files
//!   (`altond.local`, `state.sqlite*`, `roles.json`, `plugins/state.json`) and private
//!   subdirectories (`plugins/secrets`, `tsnet`, `hosts`) with Medium Mandatory Level +
//!   `NO_READ_UP | NO_WRITE_UP` (`S:(ML;;NRNW;;;ME)` / `S:(ML;OICI;NRNW;;;ME)`). Normal
//!   Medium-IL host processes and clients keep full access while Low-IL plugins receive
//!   `ERROR_ACCESS_DENIED` even when `filesystem == "host"`.
//! - **Scoped Writable Storage & Temp Dir:** Labels `ALTON_PLUGIN_DATA_DIR` and its private
//!   `.tmp` subdirectory Low Integrity (`S:(ML;OICI;NW;;;LW)`) and redirects `TEMP`, `TMP`,
//!   and `TMPDIR` there so plugins can write only inside their isolated data folder.
//! - **Hardened Job Object & Handle Hygiene:** Assigns the child while `CREATE_SUSPENDED`
//!   to a Job Object with `KILL_ON_JOB_CLOSE`, `DIE_ON_UNHANDLED_EXCEPTION`, and all eight
//!   `JOB_OBJECT_UILIMIT_*` restrictions (clipboard, handles, desktop, display, exit, atoms,
//!   system parameters), restricts inherited handles to the three stdio pipes via
//!   `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, and hides console windows via `CREATE_NO_WINDOW`.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, anyhow, bail};
use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SE_FILE_OBJECT,
            SetNamedSecurityInfoW,
        },
        CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, GetLengthSid, GetSecurityDescriptorSacl,
        LABEL_SECURITY_INFORMATION, LUA_TOKEN, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, SetTokenInformation,
        TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_GROUPS, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
    },
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
            JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
            JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
            JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Pipes::{CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT},
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
            InitializeProcThreadAttributeList, OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

use super::{FsMode, SandboxPaths, SpawnConfig, SpawnedChild};
use crate::machine::terminals::job::Tree;

const SDDL_REVISION_1: u32 = 1;
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;
const LOW_INTEGRITY_SID: &str = "S-1-16-4096";
const SDDL_MEDIUM_NO_READ_WRITE_FILE: &str = "S:(ML;;NRNW;;;ME)";
const SDDL_MEDIUM_NO_READ_WRITE_DIR: &str = "S:(ML;OICI;NRNW;;;ME)";
const SDDL_LOW_WRITABLE_DIR: &str = "S:(ML;OICI;NW;;;LW)";

const PRIVATE_ALTON_SUBDIRS: &[&str] = &["hosts", "tsnet", "plugins\\secrets"];

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

struct OwnedHandle(HANDLE);

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn new(raw: HANDLE) -> Result<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            bail!("invalid Win32 handle");
        }
        Ok(Self(raw))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    fn into_raw(self) -> HANDLE {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Owned Windows child process handle paired with a hardened sandbox Job Object.
pub(super) struct WindowsChildHandle {
    process: Option<OwnedHandle>,
}

impl WindowsChildHandle {
    pub(super) async fn kill_and_wait(&mut self) {
        let Some(handle) = self.process.take() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            unsafe {
                TerminateProcess(handle.raw(), 1);
                WaitForSingleObject(handle.raw(), 5_000);
            }
            drop(handle);
        })
        .await;
    }
}

fn to_wide_str(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn to_wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub(super) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(local) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(local);
    }
    path.to_path_buf()
}

fn set_mandatory_label(path: &Path, sddl: &str) -> Result<()> {
    let clean = strip_verbatim_prefix(path);
    let mut wide_path = to_wide_os(clean.as_os_str());
    let wide_sddl = to_wide_str(sddl);
    let mut sd: *mut std::ffi::c_void = ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide_sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return Err(anyhow!(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW({sddl}) failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let mut sacl_present: i32 = 0;
    let mut sacl = ptr::null_mut();
    let mut sacl_defaulted: i32 = 0;
    let got = unsafe { GetSecurityDescriptorSacl(sd, &mut sacl_present, &mut sacl, &mut sacl_defaulted) };
    if got == 0 || sacl_present == 0 || sacl.is_null() {
        unsafe {
            LocalFree(sd);
        }
        bail!("GetSecurityDescriptorSacl failed for `{sddl}`");
    }

    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_mut_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            sacl,
        )
    };
    unsafe {
        LocalFree(sd);
    }
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    Err(anyhow!(
        "SetNamedSecurityInfoW({sddl}) failed on {}: {}",
        clean.display(),
        std::io::Error::from_raw_os_error(rc as i32)
    ))
}

/// Seals a private directory (such as `<ALTON_HOME>/plugins/secrets`) so Low-IL sandboxed
/// plugins cannot read or write any files inside it.
pub(super) fn seal_private_dir(dir: &Path) -> Result<()> {
    set_mandatory_label(dir, SDDL_MEDIUM_NO_READ_WRITE_DIR)
}

/// Seals sensitive `<ALTON_HOME>` files (`altond.local`, `state.sqlite*`, `roles.json`, etc.)
/// and private subdirectories (`hosts`, `tsnet`, `plugins/secrets`) with Medium Mandatory Level +
/// `NO_READ_UP | NO_WRITE_UP` so Low-IL plugins cannot read or modify them.
pub(super) fn seal_alton_home(alton_home: &Path) -> Result<()> {
    if let Ok(entries) = std::fs::read_dir(alton_home) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                set_mandatory_label(&entry.path(), SDDL_MEDIUM_NO_READ_WRITE_FILE)?;
            }
        }
    }
    let plugins_dir = alton_home.join("plugins");
    if let Ok(entries) = std::fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                set_mandatory_label(&entry.path(), SDDL_MEDIUM_NO_READ_WRITE_FILE)?;
            }
        }
    }
    for rel in PRIVATE_ALTON_SUBDIRS {
        let dir = alton_home.join(rel);
        if dir.is_dir() {
            set_mandatory_label(&dir, SDDL_MEDIUM_NO_READ_WRITE_DIR)?;
        }
    }
    Ok(())
}

fn prepare_sandbox_writable_dirs(permissions: &super::PermissionsSpec, paths: &SandboxPaths<'_>) -> Result<PathBuf> {
    let clean_data = strip_verbatim_prefix(paths.data_dir);
    let sandbox_tmp = clean_data.join(".tmp");
    std::fs::create_dir_all(&sandbox_tmp)
        .with_context(|| format!("could not create plugin sandbox temp dir {}", sandbox_tmp.display()))?;
    set_mandatory_label(&clean_data, SDDL_LOW_WRITABLE_DIR)?;

    // When `filesystem == "worktree_write"`, allow Low-IL writes inside small non-home worktrees
    // without touching `$HOME`, drive roots, or `<ALTON_HOME>` itself.
    if FsMode::parse(&permissions.filesystem) == FsMode::WorktreeWrite {
        let user_home = std::env::var_os("USERPROFILE").map(PathBuf::from).map(|p| strip_verbatim_prefix(&p));
        let clean_alton_home = strip_verbatim_prefix(paths.alton_home);
        for root in paths.workspace_roots {
            let clean_root = strip_verbatim_prefix(root);
            if !clean_root.is_dir() || clean_root.parent().is_none() {
                continue;
            }
            if user_home.as_ref().is_some_and(|uh| same_windows_path(&clean_root, uh))
                || same_windows_path(&clean_root, &clean_alton_home)
                || clean_alton_home.starts_with(&clean_root)
            {
                continue;
            }
            if is_small_dir(&clean_root, 2_000) {
                let _ = set_mandatory_label(&clean_root, SDDL_LOW_WRITABLE_DIR);
            }
        }
    }
    Ok(sandbox_tmp)
}

fn same_windows_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn is_small_dir(root: &Path, limit: usize) -> bool {
    let mut count = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return false;
        };
        for entry in rd.flatten() {
            count += 1;
            if count > limit {
                return false;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    true
}

fn create_low_integrity_token() -> Result<OwnedHandle> {
    let mut proc_token: HANDLE = ptr::null_mut();
    let desired = TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_GROUPS;
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), desired, &mut proc_token) };
    if ok == 0 {
        bail!("OpenProcessToken failed: {}", std::io::Error::last_os_error());
    }
    let proc_token = OwnedHandle::new(proc_token)?;

    let mut restricted: HANDLE = ptr::null_mut();
    let mut created = unsafe {
        CreateRestrictedToken(
            proc_token.raw(),
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            ptr::null(),
            &mut restricted,
        )
    };
    if created == 0 {
        // Fallback when LUA_TOKEN is unsupported in a restricted/non-UAC session.
        created = unsafe {
            CreateRestrictedToken(
                proc_token.raw(),
                DISABLE_MAX_PRIVILEGE,
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                &mut restricted,
            )
        };
    }
    if created == 0 {
        bail!("CreateRestrictedToken failed: {}", std::io::Error::last_os_error());
    }
    let restricted = OwnedHandle::new(restricted)?;

    let wide_sid = to_wide_str(LOW_INTEGRITY_SID);
    let mut low_sid: *mut std::ffi::c_void = ptr::null_mut();
    let converted = unsafe { ConvertStringSidToSidW(wide_sid.as_ptr(), &mut low_sid) };
    if converted == 0 || low_sid.is_null() {
        bail!("ConvertStringSidToSidW(Low) failed: {}", std::io::Error::last_os_error());
    }

    let tml = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: low_sid, Attributes: SE_GROUP_INTEGRITY } };
    let info_len = (std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32) + unsafe { GetLengthSid(low_sid) };
    let set_ok =
        unsafe { SetTokenInformation(restricted.raw(), TokenIntegrityLevel, ptr::from_ref(&tml).cast(), info_len) };
    let set_err = std::io::Error::last_os_error();
    unsafe {
        LocalFree(low_sid);
    }
    if set_ok == 0 {
        bail!("SetTokenInformation(TokenIntegrityLevel=Low) failed: {set_err}");
    }
    Ok(restricted)
}

fn create_hardened_job() -> Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        bail!("CreateJobObjectW failed: {}", std::io::Error::last_os_error());
    }
    let job = OwnedHandle::new(raw)?;

    let mut ext: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    ext.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    let ok_ext = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            ptr::from_ref(&ext).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok_ext == 0 {
        bail!("SetInformationJobObject(ExtendedLimit) failed: {}", std::io::Error::last_os_error());
    }

    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    let ok_ui = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectBasicUIRestrictions,
            ptr::from_ref(&ui).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )
    };
    if ok_ui == 0 {
        bail!("SetInformationJobObject(BasicUIRestrictions) failed: {}", std::io::Error::last_os_error());
    }

    Ok(job)
}

pub(super) fn is_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| create_low_integrity_token().is_ok() && create_hardened_job().is_ok())
}

fn create_stdio_pipe(parent_writes: bool) -> Result<(NamedPipeServer, OwnedHandle)> {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut rnd = [0u8; 8];
    let _ = getrandom::fill(&mut rnd);
    let nonce = u64::from_le_bytes(rnd);
    let dir = if parent_writes { "in" } else { "out" };
    let name = format!(r"\\.\pipe\alton-sbx-{}-{seq}-{dir}-{nonce:016x}", std::process::id());
    let wide_name = to_wide_str(&name);

    let open_mode = if parent_writes {
        PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE
    };
    let server_raw = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65_536,
            65_536,
            0,
            ptr::null(),
        )
    };
    if server_raw == INVALID_HANDLE_VALUE {
        bail!("CreateNamedPipeW failed: {}", std::io::Error::last_os_error());
    }
    let server_guard = OwnedHandle::new(server_raw)?;

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    let client_access = if parent_writes { GENERIC_READ } else { GENERIC_WRITE };
    let client_raw = unsafe {
        CreateFileW(wide_name.as_ptr(), client_access, 0, &sa, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, ptr::null_mut())
    };
    if client_raw == INVALID_HANDLE_VALUE {
        bail!("CreateFileW on sandbox stdio pipe failed: {}", std::io::Error::last_os_error());
    }
    let client_guard = OwnedHandle::new(client_raw)?;

    let server = unsafe { NamedPipeServer::from_raw_handle(server_guard.into_raw().cast()) }
        .context("could not register sandbox stdio pipe with tokio")?;
    Ok((server, client_guard))
}

fn resolve_program(program: &str, current_dir: &Path, child_env: &BTreeMap<String, String>) -> Result<PathBuf> {
    let pathext_raw = child_env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATHEXT"))
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var("PATHEXT").ok())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
    let exts: Vec<&str> = pathext_raw.split(';').map(str::trim).filter(|e| !e.is_empty()).collect();

    let try_with_exts = |base: PathBuf| -> Option<PathBuf> {
        if base.is_file() {
            return Some(base);
        }
        let base_str = base.to_string_lossy();
        for ext in &exts {
            let cand = PathBuf::from(format!("{base_str}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
        None
    };

    let raw_path = Path::new(program);
    if program.contains('\\') || program.contains('/') {
        let candidate = if raw_path.is_absolute() { raw_path.to_path_buf() } else { current_dir.join(raw_path) };
        if let Some(found) = try_with_exts(candidate) {
            return Ok(strip_verbatim_prefix(&found));
        }
        bail!("could not locate executable `{program}`");
    }

    if let Some(found) = try_with_exts(current_dir.join(program)) {
        return Ok(strip_verbatim_prefix(&found));
    }

    let path_var = child_env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| std::ffi::OsString::from(v))
        .or_else(|| std::env::var_os("PATH"));
    if let Some(path_os) = path_var {
        for dir in std::env::split_paths(&path_os) {
            if let Some(found) = try_with_exts(dir.join(program)) {
                return Ok(strip_verbatim_prefix(&found));
            }
        }
    }
    bail!("could not find `{program}` on PATH");
}

fn is_batch_script(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn quote_windows_arg(arg: &str, out: &mut String) {
    let needs_quotes = arg.is_empty() || arg.bytes().any(|b| b == b' ' || b == b'\t' || b == b'"');
    if !needs_quotes {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
}

fn build_windows_cmdline(resolved: &Path, args: &[String], child_env: &BTreeMap<String, String>) -> (PathBuf, String) {
    let exe_str = resolved.to_string_lossy();
    if is_batch_script(resolved) {
        let comspec = child_env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("COMSPEC"))
            .map(|(_, v)| PathBuf::from(v))
            .or_else(|| std::env::var_os("COMSPEC").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        let mut inner = String::new();
        quote_windows_arg(&exe_str, &mut inner);
        for arg in args {
            inner.push(' ');
            quote_windows_arg(arg, &mut inner);
        }
        let mut full = String::new();
        quote_windows_arg(&comspec.to_string_lossy(), &mut full);
        full.push_str(" /d /s /c \"");
        full.push_str(&inner);
        full.push('"');
        return (comspec, full);
    }

    let mut line = String::new();
    quote_windows_arg(&exe_str, &mut line);
    for arg in args {
        line.push(' ');
        quote_windows_arg(arg, &mut line);
    }
    (resolved.to_path_buf(), line)
}

fn build_env_block(env: &BTreeMap<String, String>) -> Vec<u16> {
    let mut entries: Vec<(String, String)> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    entries.sort_by_key(|(a, _)| a.to_ascii_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in entries {
        if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
            continue;
        }
        block.extend(OsStr::new(&k).encode_wide());
        block.push(b'=' as u16);
        block.extend(OsStr::new(&v).encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn insert_env_ci(map: &mut BTreeMap<String, String>, key: &str, value: String) {
    let existing = map.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned();
    if let Some(old) = existing {
        map.remove(&old);
    }
    map.insert(key.to_owned(), value);
}

pub(super) fn spawn_sandboxed(cfg: &SpawnConfig<'_>) -> Result<SpawnedChild> {
    seal_alton_home(cfg.paths.alton_home)?;
    let sandbox_tmp = prepare_sandbox_writable_dirs(cfg.permissions, cfg.paths)?;
    let token = create_low_integrity_token()?;
    let job = create_hardened_job()?;

    // Build the clean child environment (mirroring `configure_clean_child_env`), redirecting
    // `TEMP` / `TMP` / `TMPDIR` into the Low-IL sandbox temp dir inside `data_dir`.
    let mut child_env = BTreeMap::new();
    for key in super::PASSTHROUGH_OS_ENV {
        if let Some(val) = std::env::var_os(key) {
            insert_env_ci(&mut child_env, key, val.to_string_lossy().into_owned());
        }
    }
    for extra_win_key in ["PATHEXT", "SYSTEMDRIVE"] {
        if let Some(val) = std::env::var_os(extra_win_key) {
            insert_env_ci(&mut child_env, extra_win_key, val.to_string_lossy().into_owned());
        }
    }
    let tmp_str = sandbox_tmp.to_string_lossy().into_owned();
    insert_env_ci(&mut child_env, "TEMP", tmp_str.clone());
    insert_env_ci(&mut child_env, "TMP", tmp_str.clone());
    insert_env_ci(&mut child_env, "TMPDIR", tmp_str);

    let roots_str: Vec<String> = cfg.paths.workspace_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if let Ok(roots_json) = serde_json::to_string(&roots_str) {
        insert_env_ci(&mut child_env, "ALTON_WORKSPACE_ROOTS", roots_json);
    }
    for (k, v) in cfg.env {
        insert_env_ci(&mut child_env, k, v.clone());
    }
    for (k, v) in cfg.extra_env {
        insert_env_ci(&mut child_env, k, v.clone());
    }

    let clean_cwd = strip_verbatim_prefix(cfg.current_dir);
    let resolved = resolve_program(cfg.program, &clean_cwd, &child_env)?;
    let (app_path, cmdline) = build_windows_cmdline(&resolved, cfg.args, &child_env);

    let (stdin_srv, child_stdin) = create_stdio_pipe(true)?;
    let (stdout_srv, child_stdout) = create_stdio_pipe(false)?;
    let (stderr_srv, child_stderr) = create_stdio_pipe(false)?;

    let mut inherited_handles: [HANDLE; 3] = [child_stdin.raw(), child_stdout.raw(), child_stderr.raw()];

    let mut attr_size: usize = 0;
    unsafe {
        InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attr_size);
    }
    if attr_size == 0 {
        bail!("InitializeProcThreadAttributeList size query failed: {}", std::io::Error::last_os_error());
    }
    let words = attr_size.div_ceil(std::mem::size_of::<usize>());
    let mut attr_storage: Vec<usize> = vec![0; words];
    let attr_list = attr_storage.as_mut_ptr().cast();
    let init_ok = unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) };
    if init_ok == 0 {
        bail!("InitializeProcThreadAttributeList failed: {}", std::io::Error::last_os_error());
    }

    struct AttrListGuard(*mut std::ffi::c_void);
    impl Drop for AttrListGuard {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.0);
            }
        }
    }
    let _attr_guard = AttrListGuard(attr_list);

    let upd_ok = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inherited_handles.as_mut_ptr().cast(),
            std::mem::size_of_val(&inherited_handles),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if upd_ok == 0 {
        bail!("UpdateProcThreadAttribute(HANDLE_LIST) failed: {}", std::io::Error::last_os_error());
    }

    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: child_stdin.raw(),
        hStdOutput: child_stdout.raw(),
        hStdError: child_stderr.raw(),
        ..unsafe { std::mem::zeroed() }
    };
    si.lpAttributeList = attr_list;

    let app_wide = to_wide_os(app_path.as_os_str());
    let mut cmd_wide = to_wide_str(&cmdline);
    let cwd_wide = to_wide_os(clean_cwd.as_os_str());
    let env_wide = build_env_block(&child_env);
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED;
    let created = unsafe {
        CreateProcessAsUserW(
            token.raw(),
            app_wide.as_ptr(),
            cmd_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            flags,
            env_wide.as_ptr().cast(),
            cwd_wide.as_ptr(),
            ptr::from_ref(&si).cast(),
            &mut pi,
        )
    };
    let create_err = std::io::Error::last_os_error();

    // Always close child pipe endpoints in the parent immediately after CreateProcessAsUserW.
    drop(child_stdin);
    drop(child_stdout);
    drop(child_stderr);

    if created == 0 {
        bail!("CreateProcessAsUserW(`{}`) failed: {create_err}", cfg.program);
    }

    let child_proc = OwnedHandle::new(pi.hProcess)?;
    let child_thread = OwnedHandle::new(pi.hThread)?;

    let assigned = unsafe { AssignProcessToJobObject(job.raw(), child_proc.raw()) };
    if assigned == 0 {
        let assign_err = std::io::Error::last_os_error();
        unsafe {
            TerminateProcess(child_proc.raw(), 1);
        }
        bail!("AssignProcessToJobObject failed: {assign_err}");
    }

    let resumed = unsafe { ResumeThread(child_thread.raw()) };
    if resumed == u32::MAX {
        let resume_err = std::io::Error::last_os_error();
        unsafe {
            TerminateProcess(child_proc.raw(), 1);
        }
        bail!("ResumeThread failed: {resume_err}");
    }
    drop(child_thread);

    let tree = unsafe { Tree::from_raw_job(job.into_raw()) };
    Ok(SpawnedChild {
        pid: Some(pi.dwProcessId),
        stdin: Box::new(stdin_srv),
        stdout: Box::new(stdout_srv),
        stderr: Box::new(stderr_srv),
        tree: Some(tree),
        handle: super::ChildHandle::from_windows(WindowsChildHandle { process: Some(child_proc) }),
        sandboxed: true,
    })
}
