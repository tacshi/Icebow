//! Native Windows OS-level plugin subprocess sandbox.
//!
//! Enforces kernel-backed isolation for subprocess and MCP plugins without requiring
//! Administrator privileges, external binaries, or mutating any NTFS ACL/SACL outside
//! `<ICEBOW_HOME>`:
//!
//! - **Zero User-Repository Mutation:** Every `SetNamedSecurityInfoW` call is strictly confined to
//!   `<ICEBOW_HOME>` (`ensure_inside_icebow_home`); user git repositories and `$USERPROFILE`
//!   folders are never relabeled or modified.
//! - **AppContainer (non-Node native binaries, `filesystem: "none"` + `network: false`):**
//!   Dynamically loads `CreateAppContainerProfile` / `DeriveAppContainerSidFromAppContainerName`
//!   from `userenv.dll` and spawns with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`
//!   (`CapabilityCount = 0`) when a non-Node native binary lives in a system-accessible location,
//!   giving kernel-enforced `afd.sys` network blocking and `%USERPROFILE%` isolation without
//!   modifying any ACL on `<ICEBOW_HOME>`'s root or `worktrees`.
//! - **Per-Plugin Restricted-SID Low-Integrity Token:** Derives a unique deterministic SID
//!   (`S-1-5-99-…`) per plugin ID and passes `SidsToRestrict` (including `S-1-5-12` and the
//!   current logon SID so DLL initialization succeeds cleanly) to `CreateRestrictedToken`
//!   alongside Low Mandatory Integrity (`S-1-16-4096`). Combined with Protected DACLs on
//!   `<ICEBOW_HOME>\plugins\data\<id>` and `<ICEBOW_HOME>\plugins\<id>` (and non-inheriting
//!   traverse-only access on `<ICEBOW_HOME>\plugins\data`), concurrent plugins cannot read or write
//!   each other's `plugins\data\*` or code folders while `icebowd` retains full access.
//! - **Fail-Closed Network Enforcement:** When `permissions.network` is blocked for Node.js
//!   (whose startup `realpathSync` calls `lstat` on `C:\` and `%USERPROFILE%`, which AppContainer
//!   denies without mutating host ACLs), Node.js runtimes preload a read-only network/subprocess
//!   lockdown script inside `<ICEBOW_HOME>\plugins\.icebow-no-net.cjs` (synced to ESM built-ins),
//!   and arbitrary non-Node native binaries fail closed rather than running with open WinSock.
//! - **Hardened Job Object & Handle Hygiene:** Assigns the suspended child to a Job Object with
//!   `KILL_ON_JOB_CLOSE`, `DIE_ON_UNHANDLED_EXCEPTION`, and all eight `JOB_OBJECT_UILIMIT_*`
//!   restrictions, restricting inherited handles to the three stdio pipes.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    os::windows::{ffi::OsStrExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::ExitStatus,
    ptr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
    },
    Security::{
        ACL,
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetNamedSecurityInfoW,
            SE_FILE_OBJECT, SetNamedSecurityInfoW,
        },
        CreateRestrictedToken, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, FreeSid, GetLengthSid,
        GetSecurityDescriptorDacl, GetTokenInformation, LUA_TOKEN, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
        TOKEN_ADJUST_GROUPS, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenGroups, TokenIntegrityLevel, TokenUser,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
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
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
            InitializeProcThreadAttributeList, OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

use super::{FsMode, SANDBOX_ENV, SandboxPaths, SpawnConfig, SpawnedChild};
use crate::machine::{
    acl::{apply_sddl_security, leave_only_inherited, strip_verbatim_prefix},
    terminals::job::Tree,
};

const SDDL_REVISION_1: u32 = 1;
const SE_GROUP_ENABLED: u32 = 0x0000_0004;
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES_VAL: usize = 0x0002_0009;
const HRESULT_ALREADY_EXISTS: i32 = 0x8007_00B7u32 as i32;

const LOW_INTEGRITY_SID: &str = "S-1-16-4096";
const SDDL_MEDIUM_NO_READ_WRITE_FILE: &str = "S:(ML;;NRNW;;;ME)";
const SDDL_MEDIUM_NO_READ_WRITE_DIR: &str = "S:(ML;OICI;NRNW;;;ME)";
const SDDL_MEDIUM_NO_WRITE_FILE: &str = "S:(ML;;NW;;;ME)";
const SDDL_MEDIUM_NO_WRITE_DIR: &str = "S:(ML;OICI;NW;;;ME)";
const SDDL_LOW_WRITABLE_DIR: &str = "S:(ML;OICI;NW;;;LW)";
const SDDL_LOW_TRAVERSE_PARENT_DIR: &str = "S:(ML;;NW;;;LW)";

const PRIVATE_ICEBOW_SUBDIRS: &[&str] =
    &["hosts", "tsnet", "forges", "connectors", "plugins\\secrets", "attached", "handed", "received"];
const NODE_NO_NET_FILENAME: &str = ".icebow-no-net.cjs";

const NODE_NO_NET_PRELOAD: &str = r#"'use strict';
const err = () => {
  const e = new Error('Network access is blocked by plugin permissions (`permissions.network: false`).');
  e.code = 'EACCES';
  return e;
};
const denySync = () => { throw err(); };
const denyCb = (...args) => {
  const cb = args.find((a) => typeof a === 'function');
  if (cb) queueMicrotask(() => cb(err()));
  else throw err();
};
const denyPromise = () => Promise.reject(err());
for (const m of ['node:net', 'net']) {
  const net = require(m);
  net.Socket.prototype.connect = function (...args) {
    const cb = args.find((a) => typeof a === 'function');
    if (cb) this.once('error', () => {});
    queueMicrotask(() => this.destroy(err()));
    return this;
  };
  net.Server.prototype.listen = function () {
    queueMicrotask(() => this.emit('error', err()));
    return this;
  };
}
for (const m of ['node:tls', 'tls']) {
  const tls = require(m);
  tls.connect = denySync;
  tls.createServer = denySync;
}
for (const m of ['node:dgram', 'dgram']) {
  const dgram = require(m);
  dgram.Socket.prototype.bind = denySync;
  dgram.Socket.prototype.send = denyCb;
  dgram.Socket.prototype.connect = denyCb;
}
for (const m of ['node:http', 'http', 'node:https', 'https']) {
  const h = require(m);
  h.request = denySync;
  h.get = denySync;
}
for (const m of ['node:http2', 'http2']) {
  try {
    require(m).connect = denySync;
  } catch {}
}
for (const m of ['node:dns', 'dns']) {
  const dns = require(m);
  dns.lookup = denyCb;
  dns.lookupService = denyCb;
  dns.resolve = denyCb;
  dns.resolve4 = denyCb;
  dns.resolve6 = denyCb;
  if (dns.promises) {
    dns.promises.lookup = denyPromise;
    dns.promises.lookupService = denyPromise;
    dns.promises.resolve = denyPromise;
    dns.promises.resolve4 = denyPromise;
    dns.promises.resolve6 = denyPromise;
  }
}
for (const m of ['node:child_process', 'child_process']) {
  const cp = require(m);
  for (const fn of ['spawn', 'exec', 'execFile', 'fork', 'spawnSync', 'execSync', 'execFileSync']) {
    cp[fn] = denySync;
  }
}
for (const m of ['node:worker_threads', 'worker_threads']) {
  try {
    const wt = require(m);
    wt.Worker = function Worker() { throw err(); };
  } catch {}
}
for (const m of ['node:inspector', 'inspector', 'node:inspector/promises']) {
  try {
    const ins = require(m);
    ins.open = denySync;
    ins.waitForDebugger = denySync;
  } catch {}
}
if (typeof globalThis.fetch === 'function') globalThis.fetch = denyPromise;
if (typeof globalThis.WebSocket === 'function') globalThis.WebSocket = function () { throw err(); };
try {
  const mod = require('node:module');
  if (typeof mod.syncBuiltinESMExports === 'function') mod.syncBuiltinESMExports();
} catch {}
for (const prop of ['binding', '_linkedBinding', 'dlopen']) {
  try {
    Object.defineProperty(process, prop, {
      value: denySync,
      writable: false,
      configurable: false,
    });
  } catch {}
}
"#;

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);
static ACL_SEAL_LOCK: Mutex<()> = Mutex::new(());

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut std::ffi::c_void;
    fn GetProcAddress(hModule: *mut std::ffi::c_void, lpProcName: *const u8) -> *const std::ffi::c_void;
}

type CreateAppContainerProfileFn = unsafe extern "system" fn(
    app_container_name: *const u16,
    display_name: *const u16,
    description: *const u16,
    capabilities: *const SID_AND_ATTRIBUTES,
    capability_count: u32,
    pp_sid_app_container_sid: *mut *mut std::ffi::c_void,
) -> i32;

type DeriveAppContainerSidFn = unsafe extern "system" fn(
    app_container_name: *const u16,
    ppsid_app_container_sid: *mut *mut std::ffi::c_void,
) -> i32;

#[repr(C)]
struct SecurityCapabilities {
    app_container_sid: *mut std::ffi::c_void,
    capabilities: *mut SID_AND_ATTRIBUTES,
    capability_count: u32,
    reserved: u32,
}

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

struct LocalSidGuard(*mut std::ffi::c_void);

impl Drop for LocalSidGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

/// An access list read from its SDDL text, with the descriptor it lies in.
struct Dacl {
    dacl: *mut ACL,
    _descriptor: LocalSidGuard,
}

impl Dacl {
    fn parse(sddl: &str) -> Result<Self> {
        let wide = to_wide_str(sddl);
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 || descriptor.is_null() {
            bail!("could not build DACL `{sddl}`: {}", std::io::Error::last_os_error());
        }
        let descriptor = LocalSidGuard(descriptor);
        let (mut dacl, mut present, mut defaulted) = (ptr::null_mut(), 0, 0);
        let got = unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) };
        if got == 0 || present == 0 || dacl.is_null() {
            bail!("GetSecurityDescriptorDacl failed for `{sddl}`");
        }
        Ok(Self { dacl, _descriptor: descriptor })
    }
}

struct FreeSidGuard(*mut std::ffi::c_void);

impl Drop for FreeSidGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeSid(self.0);
            }
        }
    }
}

/// Owned Windows child process handle paired with a hardened sandbox Job Object.
pub(super) struct WindowsChildHandle {
    process: Option<OwnedHandle>,
}

impl WindowsChildHandle {
    pub(super) fn exit_status(&self) -> Option<ExitStatus> {
        let process = self.process.as_ref()?;
        let mut code = 0;
        let left = unsafe {
            WaitForSingleObject(process.raw(), 0) == WAIT_OBJECT_0 && GetExitCodeProcess(process.raw(), &mut code) != 0
        };
        left.then(|| ExitStatus::from_raw(code))
    }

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

fn clean_canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map(|p| strip_verbatim_prefix(&p)).unwrap_or_else(|_| strip_verbatim_prefix(path))
}

/// Hard safety invariant: Windows sandbox ACL/SACL mutations are strictly confined inside
/// `<ICEBOW_HOME>` and must NEVER touch user git repositories or `$USERPROFILE`.
fn ensure_inside_icebow_home(icebow_home: &Path, target: &Path) -> Result<()> {
    let base = clean_canonical(icebow_home);
    let cand = clean_canonical(target);
    let base_lc = base.to_string_lossy().to_ascii_lowercase();
    let cand_lc = cand.to_string_lossy().to_ascii_lowercase();
    let base_trimmed = base_lc.trim_end_matches(['\\', '/']);
    if cand_lc == base_trimmed
        || cand_lc.strip_prefix(base_trimmed).is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    {
        return Ok(());
    }
    bail!(
        "refusing to modify Windows security descriptor on {} outside ICEBOW_HOME ({})",
        cand.display(),
        base.display()
    )
}

fn derive_plugin_restricted_sid_string(plugin_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"icebow-win-plugin-restricted-sid:v1:");
    hasher.update(plugin_id.trim().as_bytes());
    let digest = hasher.finalize();
    let w1 = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]).max(1);
    let w2 = u32::from_le_bytes([digest[4], digest[5], digest[6], digest[7]]).max(1);
    let w3 = u32::from_le_bytes([digest[8], digest[9], digest[10], digest[11]]).max(1);
    format!("S-1-5-99-{w1}-{w2}-{w3}")
}

fn sid_to_string(sid: *mut std::ffi::c_void) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    let mut wide_ptr: *mut u16 = ptr::null_mut();
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut wide_ptr) };
    if ok == 0 || wide_ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *wide_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(wide_ptr, len);
        let text = String::from_utf16_lossy(slice);
        LocalFree(wide_ptr.cast());
        Some(text)
    }
}

struct HostTokenSids {
    user_sid: String,
    /// Enabled non-logon session SIDs (`IU`, `SU`, `BG`, `NU`, or `LOCAL`) present in `icebowd`'s
    /// normal token and omitted from `SidsToRestrict`, so Protected DACLs on `plugins\data\<id>`
    /// always grant full access to `icebowd` while isolating sibling plugins from each other.
    host_session_sids: Vec<String>,
    /// Current logon session SID(s) (`S-1-5-5-X-Y`), included in `SidsToRestrict` so child
    /// processes can open the session window station/desktop during DLL initialization instead of
    /// failing with `STATUS_DLL_INIT_FAILED` (`0xC0000142`).
    logon_sids: Vec<String>,
}

fn inspect_current_process_sids() -> Result<HostTokenSids> {
    let mut proc_token: HANDLE = ptr::null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut proc_token) };
    if ok == 0 {
        bail!("OpenProcessToken(TOKEN_QUERY) failed: {}", std::io::Error::last_os_error());
    }
    let proc_token = OwnedHandle::new(proc_token)?;

    let mut user_len: u32 = 0;
    unsafe {
        GetTokenInformation(proc_token.raw(), TokenUser, ptr::null_mut(), 0, &mut user_len);
    }
    if user_len == 0 {
        bail!("GetTokenInformation(TokenUser) size query failed");
    }
    let mut user_buf = vec![0u8; user_len as usize];
    let got_user = unsafe {
        GetTokenInformation(proc_token.raw(), TokenUser, user_buf.as_mut_ptr().cast(), user_len, &mut user_len)
    };
    if got_user == 0 {
        bail!("GetTokenInformation(TokenUser) failed: {}", std::io::Error::last_os_error());
    }
    let tu = unsafe { &*user_buf.as_ptr().cast::<TOKEN_USER>() };
    let user_sid = sid_to_string(tu.User.Sid).ok_or_else(|| anyhow!("could not format TokenUser SID"))?;

    let mut groups_len: u32 = 0;
    unsafe {
        GetTokenInformation(proc_token.raw(), TokenGroups, ptr::null_mut(), 0, &mut groups_len);
    }
    let mut host_session_sids = Vec::new();
    let mut logon_sids = Vec::new();
    if groups_len > 0 {
        let mut groups_buf = vec![0u8; groups_len as usize];
        let got_groups = unsafe {
            GetTokenInformation(
                proc_token.raw(),
                TokenGroups,
                groups_buf.as_mut_ptr().cast(),
                groups_len,
                &mut groups_len,
            )
        };
        if got_groups != 0 {
            let tg = groups_buf.as_ptr().cast::<TOKEN_GROUPS>();
            let count = unsafe { (*tg).GroupCount as usize };
            let groups_ptr = unsafe { ptr::addr_of!((*tg).Groups).cast::<SID_AND_ATTRIBUTES>() };
            let groups = unsafe { std::slice::from_raw_parts(groups_ptr, count) };
            for g in groups {
                if (g.Attributes & SE_GROUP_ENABLED) == 0 {
                    continue;
                }
                let Some(s) = sid_to_string(g.Sid) else { continue };
                let is_logon = (g.Attributes & SE_GROUP_LOGON_ID) != 0 || s.starts_with("S-1-5-5-");
                if is_logon {
                    if !logon_sids.contains(&s) {
                        logon_sids.push(s);
                    }
                    continue;
                }
                let is_session_well_known = matches!(s.as_str(), "S-1-5-4" | "S-1-5-6" | "S-1-5-3" | "S-1-5-2");
                if is_session_well_known && !host_session_sids.contains(&s) {
                    host_session_sids.push(s);
                }
            }
            if host_session_sids.is_empty() {
                for g in groups {
                    if (g.Attributes & SE_GROUP_ENABLED) == 0 {
                        continue;
                    }
                    let Some(s) = sid_to_string(g.Sid) else { continue };
                    if matches!(s.as_str(), "S-1-2-0" | "S-1-5-15") && !host_session_sids.contains(&s) {
                        host_session_sids.push(s);
                    }
                }
            }
        }
    }

    Ok(HostTokenSids { user_sid, host_session_sids, logon_sids })
}

fn set_mandatory_label_in_home(icebow_home: &Path, path: &Path, sddl: &str) -> Result<()> {
    ensure_inside_icebow_home(icebow_home, path)?;
    apply_sddl_security(path, sddl, false)
}

fn set_protected_dacl_and_sacl_in_home(icebow_home: &Path, path: &Path, sddl: &str) -> Result<()> {
    ensure_inside_icebow_home(icebow_home, path)?;
    apply_sddl_security(path, sddl, true)
}

/// Removes explicit ACEs naming a specific AppContainer SID (`S-1-15-2-…`) from `dir`'s DACL.
///
/// Windows denies the per-plugin Restricted-SID Low-IL token on any directory whose DACL carries
/// such an ACE, even when the user SID is granted full access. Earlier sandbox builds granted
/// AppContainer profiles traverse ACEs on `<ICEBOW_HOME>` and `<ICEBOW_HOME>\plugins`; with those
/// ACEs left behind, Node's startup `realpathSync` fails with `EPERM` on `lstat` and every Node
/// plugin exits before its handshake. Inherited ACEs and the DACL's protection state are kept.
fn strip_appcontainer_aces_in_home(icebow_home: &Path, dir: &Path) -> Result<()> {
    ensure_inside_icebow_home(icebow_home, dir)?;
    let clean = strip_verbatim_prefix(dir);
    let mut wide_path = to_wide_os(clean.as_os_str());
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    if rc != ERROR_SUCCESS || sd.is_null() {
        bail!("GetNamedSecurityInfoW failed on {}: {}", clean.display(), std::io::Error::from_raw_os_error(rc as i32));
    }
    let _sd_guard = LocalSidGuard(sd);

    let mut sddl_ptr: *mut u16 = ptr::null_mut();
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut sddl_ptr,
            ptr::null_mut(),
        )
    };
    if ok == 0 || sddl_ptr.is_null() {
        bail!("ConvertSecurityDescriptorToStringSecurityDescriptorW failed: {}", std::io::Error::last_os_error());
    }
    let _str_guard = LocalSidGuard(sddl_ptr.cast());
    let len = (0..).take_while(|&i| unsafe { *sddl_ptr.add(i) } != 0).count();
    let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sddl_ptr, len) });

    let Some(stripped) = without_appcontainer_aces(&sddl) else {
        return Ok(());
    };
    let protected = dacl_is_protected(&stripped);
    let rebuilt = Dacl::parse(&stripped)?;
    let protection =
        if protected { PROTECTED_DACL_SECURITY_INFORMATION } else { UNPROTECTED_DACL_SECURITY_INFORMATION };
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | protection,
            ptr::null_mut(),
            ptr::null_mut(),
            rebuilt.dacl,
            ptr::null_mut(),
        )
    };
    if rc != ERROR_SUCCESS {
        bail!("SetNamedSecurityInfoW failed on {}: {}", clean.display(), std::io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// Returns `sddl` with every non-inherited ACE for an AppContainer SID removed, or `None` when it
/// has none.
fn without_appcontainer_aces(sddl: &str) -> Option<String> {
    let mut out = String::with_capacity(sddl.len());
    let mut changed = false;
    let mut rest = sddl;
    while let Some(start) = rest.find('(') {
        let Some(len) = rest[start..].find(')') else { break };
        let ace = &rest[start..=start + len];
        out.push_str(&rest[..start]);
        let fields: Vec<&str> = ace[1..ace.len() - 1].split(';').collect();
        let inherited = fields.get(1).is_some_and(|flags| flags.contains("ID"));
        let appcontainer = fields.last().is_some_and(|sid| sid.starts_with("S-1-15-2-"));
        if appcontainer && !inherited {
            changed = true;
        } else {
            out.push_str(ace);
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

fn dacl_is_protected(sddl: &str) -> bool {
    sddl.split_once("D:").is_some_and(|(_, dacl)| dacl.chars().take_while(|c| *c != '(').any(|c| c == 'P'))
}

fn build_host_full_access_aces(host_sids: &HostTokenSids) -> String {
    let mut aces = String::from("(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    let mut granted: Vec<&str> = vec!["S-1-5-4", "S-1-5-6", "S-1-5-3", "S-1-5-2"];
    for sid in &host_sids.host_session_sids {
        if !granted.contains(&sid.as_str()) {
            granted.push(sid.as_str());
        }
    }
    for sid in granted {
        aces.push_str(&format!("(A;OICI;FA;;;{sid})"));
    }
    aces
}

fn isolate_plugin_data_dir(
    icebow_home: &Path,
    data_dir: &Path,
    plugin_id: &str,
    host_sids: &HostTokenSids,
    extra_appcontainer_sid: Option<&str>,
) -> Result<()> {
    if host_sids.host_session_sids.is_empty() {
        return set_mandatory_label_in_home(icebow_home, data_dir, SDDL_LOW_WRITABLE_DIR);
    }
    let plugin_sid = derive_plugin_restricted_sid_string(plugin_id);
    let mut sddl = format!("D:P{}(A;OICI;0x1301bf;;;{plugin_sid})", build_host_full_access_aces(host_sids));
    if let Some(ac_sid) = extra_appcontainer_sid {
        sddl.push_str(&format!("(A;OICI;0x1301bf;;;{ac_sid})"));
    }
    sddl.push_str(SDDL_LOW_WRITABLE_DIR);
    set_protected_dacl_and_sacl_in_home(icebow_home, data_dir, &sddl)?;
    if let Err(why) = leave_only_inherited(data_dir) {
        crate::host_log!("some data of the plugin {plugin_id} may be open to other plugins: {why:#}");
    }
    Ok(())
}

fn isolate_plugin_code_dir(
    icebow_home: &Path,
    plugin_dir: &Path,
    plugin_id: &str,
    host_sids: &HostTokenSids,
    extra_appcontainer_sid: Option<&str>,
) -> Result<()> {
    if !plugin_dir.is_dir() || ensure_inside_icebow_home(icebow_home, plugin_dir).is_err() {
        return Ok(());
    }
    if host_sids.host_session_sids.is_empty() {
        return set_mandatory_label_in_home(icebow_home, plugin_dir, SDDL_MEDIUM_NO_WRITE_DIR);
    }
    let plugin_sid = derive_plugin_restricted_sid_string(plugin_id);
    let mut sddl = format!("D:P{}(A;OICI;0x1200a9;;;{plugin_sid})", build_host_full_access_aces(host_sids));
    if let Some(ac_sid) = extra_appcontainer_sid {
        sddl.push_str(&format!("(A;OICI;0x1200a9;;;{ac_sid})"));
    }
    sddl.push_str(SDDL_MEDIUM_NO_WRITE_DIR);
    set_protected_dacl_and_sacl_in_home(icebow_home, plugin_dir, &sddl)
}

/// Seals sensitive `<ICEBOW_HOME>` files (`icebowd.local`, `state.sqlite*`, `roles.json`, etc.),
/// private subdirectories (`PRIVATE_ICEBOW_SUBDIRS`), staging dot-directories, and
/// sibling `plugins\<other>` / `plugins\data\<other>` directories.
fn seal_icebow_home(icebow_home: &Path, host_sids: &HostTokenSids, active_ac_sid: Option<&str>) -> Result<()> {
    if let Ok(entries) = std::fs::read_dir(icebow_home) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                set_mandatory_label_in_home(icebow_home, &entry.path(), SDDL_MEDIUM_NO_READ_WRITE_FILE)?;
            }
        }
    }
    for rel in PRIVATE_ICEBOW_SUBDIRS {
        let dir = icebow_home.join(rel);
        if dir.is_dir() {
            set_mandatory_label_in_home(icebow_home, &dir, SDDL_MEDIUM_NO_READ_WRITE_DIR)?;
        }
    }

    let plugins_dir = icebow_home.join("plugins");
    // Node's `realpathSync` stats every ancestor of the plugin code and data dirs.
    strip_appcontainer_aces_in_home(icebow_home, icebow_home)?;
    strip_appcontainer_aces_in_home(icebow_home, &plugins_dir)?;
    if let Ok(entries) = std::fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_file() {
                let sddl = if name.eq_ignore_ascii_case(NODE_NO_NET_FILENAME) {
                    SDDL_MEDIUM_NO_WRITE_FILE
                } else {
                    SDDL_MEDIUM_NO_READ_WRITE_FILE
                };
                set_mandatory_label_in_home(icebow_home, &path, sddl)?;
            } else if ft.is_dir() {
                if name == "secrets" || name.starts_with('.') {
                    set_mandatory_label_in_home(icebow_home, &path, SDDL_MEDIUM_NO_READ_WRITE_DIR)?;
                } else if name != "data" {
                    let _ = isolate_plugin_code_dir(icebow_home, &path, &name, host_sids, None);
                }
            }
        }
    }

    let data_root = plugins_dir.join("data");
    if data_root.is_dir() {
        if !host_sids.host_session_sids.is_empty() {
            // Allow restricted tokens to traverse and stat `plugins\data` (`0x001000a0` =
            // `SYNCHRONIZE | FILE_TRAVERSE | FILE_READ_ATTRIBUTES`, non-inheriting) so
            // `realpathSync(ICEBOW_PLUGIN_DATA_DIR)` works without allowing directory listing.
            // AppContainer children get the same via ALL APPLICATION PACKAGES (`AC`): an ACE naming
            // one AppContainer SID would deny every Restricted-SID plugin token on this shared dir.
            let mut parent_sddl = format!("D:P{}(A;;0x001000a0;;;WD)", build_host_full_access_aces(host_sids));
            if active_ac_sid.is_some() {
                parent_sddl.push_str("(A;;0x001000a0;;;AC)");
            }
            parent_sddl.push_str(SDDL_LOW_TRAVERSE_PARENT_DIR);
            set_protected_dacl_and_sacl_in_home(icebow_home, &data_root, &parent_sddl)?;
        } else {
            set_mandatory_label_in_home(icebow_home, &data_root, SDDL_MEDIUM_NO_READ_WRITE_FILE)?;
        }
        if let Ok(entries) = std::fs::read_dir(&data_root) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    let sib_id = entry.file_name().to_string_lossy().into_owned();
                    let _ = isolate_plugin_data_dir(icebow_home, &entry.path(), &sib_id, host_sids, None);
                }
            }
        }
    }
    Ok(())
}

fn prepare_sandbox_writable_dirs(
    plugin_id: &str,
    paths: &SandboxPaths<'_>,
    host_sids: &HostTokenSids,
    ac_sid: Option<&str>,
) -> Result<PathBuf> {
    let clean_data = strip_verbatim_prefix(paths.data_dir);
    let sandbox_tmp = clean_data.join(".tmp");
    std::fs::create_dir_all(&sandbox_tmp)
        .with_context(|| format!("could not create plugin sandbox temp dir {}", sandbox_tmp.display()))?;
    isolate_plugin_data_dir(paths.icebow_home, &clean_data, plugin_id, host_sids, ac_sid)?;
    isolate_plugin_code_dir(paths.icebow_home, paths.plugin_dir, plugin_id, host_sids, ac_sid)?;
    Ok(sandbox_tmp)
}

fn ensure_node_no_net_preload(icebow_home: &Path) -> Result<PathBuf> {
    let plugins_dir = icebow_home.join("plugins");
    std::fs::create_dir_all(&plugins_dir)?;
    let preload_path = plugins_dir.join(NODE_NO_NET_FILENAME);
    let needs_write = std::fs::read_to_string(&preload_path).map(|s| s != NODE_NO_NET_PRELOAD).unwrap_or(true);
    if needs_write {
        std::fs::write(&preload_path, NODE_NO_NET_PRELOAD)
            .with_context(|| format!("could not write {}", preload_path.display()))?;
    }
    set_mandatory_label_in_home(icebow_home, &preload_path, SDDL_MEDIUM_NO_WRITE_FILE)?;
    Ok(strip_verbatim_prefix(&preload_path))
}

fn convert_sid(sddl_sid: &str) -> Result<LocalSidGuard> {
    let wide = to_wide_str(sddl_sid);
    let mut sid: *mut std::ffi::c_void = ptr::null_mut();
    let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
    if ok == 0 || sid.is_null() {
        bail!("ConvertStringSidToSidW({sddl_sid}) failed: {}", std::io::Error::last_os_error());
    }
    Ok(LocalSidGuard(sid))
}

fn create_low_integrity_token(plugin_id: Option<&str>, host_sids: Option<&HostTokenSids>) -> Result<OwnedHandle> {
    let mut proc_token: HANDLE = ptr::null_mut();
    let desired = TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_GROUPS;
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), desired, &mut proc_token) };
    if ok == 0 {
        bail!("OpenProcessToken failed: {}", std::io::Error::last_os_error());
    }
    let proc_token = OwnedHandle::new(proc_token)?;

    let mut sid_guards = Vec::new();
    let mut restricted_attrs = Vec::new();
    if let (Some(pid), Some(hs)) = (plugin_id, host_sids)
        && !hs.host_session_sids.is_empty()
    {
        let plugin_sid_str = derive_plugin_restricted_sid_string(pid);
        for s in [hs.user_sid.as_str(), "S-1-1-0", "S-1-5-32-545", "S-1-5-11", "S-1-5-12", plugin_sid_str.as_str()] {
            let guard = convert_sid(s)?;
            restricted_attrs.push(SID_AND_ATTRIBUTES { Sid: guard.0, Attributes: 0 });
            sid_guards.push(guard);
        }
        for logon in &hs.logon_sids {
            let guard = convert_sid(logon)?;
            restricted_attrs.push(SID_AND_ATTRIBUTES { Sid: guard.0, Attributes: 0 });
            sid_guards.push(guard);
        }
    }
    let restrict_ptr = if restricted_attrs.is_empty() { ptr::null() } else { restricted_attrs.as_ptr() };
    let restrict_count = restricted_attrs.len() as u32;

    let mut restricted: HANDLE = ptr::null_mut();
    let mut created = unsafe {
        CreateRestrictedToken(
            proc_token.raw(),
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            0,
            ptr::null(),
            0,
            ptr::null(),
            restrict_count,
            restrict_ptr,
            &mut restricted,
        )
    };
    if created == 0 {
        created = unsafe {
            CreateRestrictedToken(
                proc_token.raw(),
                DISABLE_MAX_PRIVILEGE,
                0,
                ptr::null(),
                0,
                ptr::null(),
                restrict_count,
                restrict_ptr,
                &mut restricted,
            )
        };
    }
    drop(sid_guards);
    if created == 0 {
        bail!("CreateRestrictedToken failed: {}", std::io::Error::last_os_error());
    }
    let restricted = OwnedHandle::new(restricted)?;

    if let Some(host) = host_sids {
        let_token_open_its_own(&restricted, host)?;
    }

    let low_sid = convert_sid(LOW_INTEGRITY_SID)?;
    let tml = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: low_sid.0, Attributes: SE_GROUP_INTEGRITY } };
    let info_len = (std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32) + unsafe { GetLengthSid(low_sid.0) };
    let set_ok =
        unsafe { SetTokenInformation(restricted.raw(), TokenIntegrityLevel, ptr::from_ref(&tml).cast(), info_len) };
    let set_err = std::io::Error::last_os_error();
    drop(low_sid);
    if set_ok == 0 {
        bail!("SetTokenInformation(TokenIntegrityLevel=Low) failed: {set_err}");
    }
    Ok(restricted)
}

/// Has what a process with this token makes, itself first of all, belong to the host's user. The
/// token of a host that runs as administrator would leave it to Administrators, whom a restricted
/// token no longer counts as: the plugin then dies as it starts (`0xC0000142`), without a word.
fn let_token_open_its_own(token: &OwnedHandle, host: &HostTokenSids) -> Result<()> {
    let own = Dacl::parse(&format!("D:(A;;GA;;;SY)(A;;GA;;;{})", host.user_sid))?;
    let default = TOKEN_DEFAULT_DACL { DefaultDacl: own.dacl };
    let len = std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32;
    let ok = unsafe { SetTokenInformation(token.raw(), TokenDefaultDacl, ptr::from_ref(&default).cast(), len) };
    if ok == 0 {
        bail!("SetTokenInformation(TokenDefaultDacl) failed: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

fn ensure_appcontainer_sid(plugin_id: &str, icebow_home: &Path) -> Option<(FreeSidGuard, String)> {
    static USERENV: OnceLock<Option<(CreateAppContainerProfileFn, DeriveAppContainerSidFn)>> = OnceLock::new();
    let &(create_fn, derive_fn) = USERENV
        .get_or_init(|| unsafe {
            let lib_wide = to_wide_str("userenv.dll");
            let module = LoadLibraryW(lib_wide.as_ptr());
            if module.is_null() {
                return None;
            }
            let create_ptr = GetProcAddress(module, c"CreateAppContainerProfile".as_ptr().cast());
            let derive_ptr = GetProcAddress(module, c"DeriveAppContainerSidFromAppContainerName".as_ptr().cast());
            if create_ptr.is_null() || derive_ptr.is_null() {
                return None;
            }
            Some((
                std::mem::transmute::<*const std::ffi::c_void, CreateAppContainerProfileFn>(create_ptr),
                std::mem::transmute::<*const std::ffi::c_void, DeriveAppContainerSidFn>(derive_ptr),
            ))
        })
        .as_ref()?;

    let mut hasher = Sha256::new();
    hasher.update(clean_canonical(icebow_home).to_string_lossy().to_ascii_lowercase().as_bytes());
    let home_tag = &format!("{:x}", hasher.finalize())[..10];
    let safe_id: String = plugin_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' })
        .take(32)
        .collect();
    let profile_name = format!("icebow.plugin.{home_tag}.{safe_id}");
    let name_wide = to_wide_str(&profile_name);
    let display_wide = to_wide_str("Icebow Sandboxed Plugin");
    let desc_wide = to_wide_str("Icebow OS-sandboxed host plugin subprocess");

    let mut raw_sid: *mut std::ffi::c_void = ptr::null_mut();
    let hr = unsafe {
        create_fn(name_wide.as_ptr(), display_wide.as_ptr(), desc_wide.as_ptr(), ptr::null(), 0, &mut raw_sid)
    };
    if hr < 0 {
        if hr != HRESULT_ALREADY_EXISTS {
            return None;
        }
        let hr_derive = unsafe { derive_fn(name_wide.as_ptr(), &mut raw_sid) };
        if hr_derive < 0 || raw_sid.is_null() {
            return None;
        }
    }
    if raw_sid.is_null() {
        return None;
    }
    let guard = FreeSidGuard(raw_sid);
    let sid_str = sid_to_string(guard.0)?;
    Some((guard, sid_str))
}

fn is_node_exe(path: &Path) -> bool {
    path.file_stem().and_then(|s| s.to_str()).is_some_and(|stem| stem.eq_ignore_ascii_case("node"))
}

fn parse_node_permission_flag(version_stdout: &str) -> Option<&'static str> {
    let trimmed = version_stdout.trim().strip_prefix('v')?;
    let mut parts = trimmed.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if major >= 23 || (major == 22 && minor >= 13) {
        Some("--permission")
    } else if major >= 20 {
        Some("--experimental-permission")
    } else {
        None
    }
}

fn detect_node_permission_flag(node_exe: &Path) -> Option<&'static str> {
    use std::{collections::HashMap, os::windows::process::CommandExt};

    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<&'static str>>>> = OnceLock::new();
    let key = clean_canonical(node_exe);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&cached) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return cached;
    }
    let flag = std::process::Command::new(node_exe)
        .arg("--version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| parse_node_permission_flag(&String::from_utf8_lossy(&o.stdout)));
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, flag);
    flag
}

fn is_sensitive_windows_user_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".icebow"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".kube"
            | ".docker"
            | ".azure"
            | ".claude"
            | ".codex"
            | ".gemini"
            | ".1password"
            | ".password-store"
            | ".mozilla"
            | ".config"
            | ".local"
            | ".cargo"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | ".claude.json"
            | "appdata"
            | "ntuser.dat"
    )
}

fn push_unique_clean_path(out: &mut Vec<PathBuf>, candidate: &Path) {
    let clean = clean_canonical(candidate);
    if !clean.as_os_str().is_empty()
        && !out.iter().any(|p| p.to_string_lossy().eq_ignore_ascii_case(&clean.to_string_lossy()))
    {
        out.push(clean);
    }
}

/// Builds Node.js 20+ native C++ Permission Model flags (`--permission`, `--allow-fs-read=...`,
/// `--allow-fs-write=...`) so a Low-Integrity Node plugin cannot read `%USERPROFILE%\.ssh`,
/// user repositories, or `<ICEBOW_HOME>\worktrees` under `FsMode::None`, nor spawn `worker_threads`
/// or `child_process` to escape preload restrictions.
fn build_node_permission_args(
    node_exe: &Path,
    cfg: &SpawnConfig<'_>,
    fs_mode: FsMode,
    net_blocked: bool,
    preload: Option<&Path>,
) -> Vec<String> {
    if fs_mode == FsMode::Host {
        return Vec::new();
    }
    let Some(perm_flag) = detect_node_permission_flag(node_exe) else {
        return Vec::new();
    };

    let icebow_home_clean = clean_canonical(cfg.paths.icebow_home);
    let icebow_home_lower = icebow_home_clean.to_string_lossy().to_ascii_lowercase();
    let user_home_clean =
        std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()).map(|v| clean_canonical(Path::new(&v)));

    let mut read_paths = Vec::new();
    if let Some(node_dir) = node_exe.parent() {
        push_unique_clean_path(&mut read_paths, node_dir);
    }
    push_unique_clean_path(&mut read_paths, cfg.paths.plugin_dir);
    push_unique_clean_path(&mut read_paths, cfg.paths.data_dir);
    if let Some(preload_path) = preload {
        push_unique_clean_path(&mut read_paths, preload_path);
    }

    // Allow manifest-configured script entrypoints (e.g. `"tier": "mcp"` pointing at an external `.mjs`/`.js`)
    // without opening `<ICEBOW_HOME>` secrets or sensitive `$HOME` dot-directories.
    for arg in cfg.args {
        if arg.starts_with('-') {
            continue;
        }
        let raw = Path::new(arg);
        let candidate = if raw.is_absolute() { raw.to_path_buf() } else { cfg.current_dir.join(raw) };
        if !candidate.is_file() {
            continue;
        }
        let canon = clean_canonical(&candidate);
        let canon_lower = canon.to_string_lossy().to_ascii_lowercase();
        let inside_icebow_home = canon_lower.starts_with(icebow_home_lower.trim_end_matches(['\\', '/']));
        if inside_icebow_home {
            // `plugin_dir` and `data_dir` are already granted above; never grant other `<ICEBOW_HOME>` files.
            continue;
        }
        if canon.components().any(|c| c.as_os_str().to_str().is_some_and(is_sensitive_windows_user_entry)) {
            continue;
        }
        push_unique_clean_path(&mut read_paths, &canon);
        if let Some(parent) = canon.parent() {
            let pkg_json = parent.join("package.json");
            if pkg_json.is_file() {
                push_unique_clean_path(&mut read_paths, &pkg_json);
            }
            let node_modules = parent.join("node_modules");
            if node_modules.is_dir() {
                push_unique_clean_path(&mut read_paths, &node_modules);
            }
        }
    }

    let mut write_paths = Vec::new();
    push_unique_clean_path(&mut write_paths, cfg.paths.data_dir);

    if matches!(fs_mode, FsMode::WorktreeRead | FsMode::WorktreeWrite) {
        let can_write_wt = fs_mode == FsMode::WorktreeWrite;
        for root in cfg.paths.workspace_roots {
            let canon_root = clean_canonical(root);
            let root_lower = canon_root.to_string_lossy().to_ascii_lowercase();
            // Never open `<ICEBOW_HOME>` as a whole; allow only `<ICEBOW_HOME>\worktrees` underneath it.
            if root_lower == icebow_home_lower.trim_end_matches(['\\', '/']) {
                let wt = icebow_home_clean.join("worktrees");
                let _ = std::fs::create_dir_all(&wt);
                push_unique_clean_path(&mut read_paths, &wt);
                if can_write_wt {
                    push_unique_clean_path(&mut write_paths, &wt);
                }
                continue;
            }
            // If `$HOME` (`%USERPROFILE%`) itself is a workspace root, expand only non-sensitive children.
            if user_home_clean
                .as_ref()
                .is_some_and(|uh| uh.to_string_lossy().eq_ignore_ascii_case(&canon_root.to_string_lossy()))
            {
                if let Ok(entries) = std::fs::read_dir(&canon_root) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if is_sensitive_windows_user_entry(&name) {
                            continue;
                        }
                        let ep = entry.path();
                        push_unique_clean_path(&mut read_paths, &ep);
                        if can_write_wt {
                            push_unique_clean_path(&mut write_paths, &ep);
                        }
                    }
                }
                continue;
            }
            if root_lower.starts_with(icebow_home_lower.trim_end_matches(['\\', '/'])) {
                let wt_prefix = icebow_home_clean.join("worktrees").to_string_lossy().to_ascii_lowercase();
                if !root_lower.starts_with(wt_prefix.trim_end_matches(['\\', '/'])) {
                    continue;
                }
                let _ = std::fs::create_dir_all(&canon_root);
            }
            if canon_root.exists() {
                push_unique_clean_path(&mut read_paths, &canon_root);
                if can_write_wt {
                    push_unique_clean_path(&mut write_paths, &canon_root);
                }
            }
        }
    }

    let mut flags = Vec::with_capacity(2 + read_paths.len() + write_paths.len());
    flags.push(perm_flag.to_owned());
    // Built-in tunnel/OTA helpers (`network: ["*"]`) invoke `cloudflared` / `tailscale` CLIs.
    if !net_blocked && matches!(cfg.plugin_id, "preview-tunnel" | "mobile-ota") {
        flags.push("--allow-child-process".to_owned());
        if perm_flag == "--permission" {
            flags.push("--disable-warning=PERM0002".to_owned());
        }
    }
    for rp in read_paths {
        flags.push(format!("--allow-fs-read={}", rp.display()));
    }
    for wp in write_paths {
        flags.push(format!("--allow-fs-write={}", wp.display()));
    }
    flags
}

fn is_system_accessible_exe(app_path: &Path, plugin_dir: &Path) -> bool {
    let cand = clean_canonical(app_path).to_string_lossy().to_ascii_lowercase();
    let pdir = clean_canonical(plugin_dir).to_string_lossy().to_ascii_lowercase();
    if cand.starts_with(pdir.trim_end_matches(['\\', '/'])) {
        return true;
    }
    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "SystemRoot"] {
        if let Some(val) = std::env::var_os(env_key) {
            let prefix = clean_canonical(&PathBuf::from(val)).to_string_lossy().to_ascii_lowercase();
            let trimmed = prefix.trim_end_matches(['\\', '/']);
            if !trimmed.is_empty() && cand.starts_with(trimmed) {
                return true;
            }
        }
    }
    false
}

fn args_stay_within_plugin(args: &[String], plugin_dir: &Path, data_dir: &Path) -> bool {
    let pdir = clean_canonical(plugin_dir).to_string_lossy().to_ascii_lowercase();
    let ddir = clean_canonical(data_dir).to_string_lossy().to_ascii_lowercase();
    for arg in args {
        let p = Path::new(arg);
        if p.is_absolute() {
            let c = clean_canonical(p).to_string_lossy().to_ascii_lowercase();
            if !c.starts_with(pdir.trim_end_matches(['\\', '/'])) && !c.starts_with(ddir.trim_end_matches(['\\', '/']))
            {
                return false;
            }
        }
    }
    true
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
    *AVAILABLE.get_or_init(|| create_low_integrity_token(None, None).is_ok() && create_hardened_job().is_ok())
}

fn create_stdio_pipe(parent_writes: bool) -> Result<(NamedPipeServer, OwnedHandle)> {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut rnd = [0u8; 8];
    let _ = getrandom::fill(&mut rnd);
    let nonce = u64::from_le_bytes(rnd);
    let dir = if parent_writes { "in" } else { "out" };
    let name = format!(r"\\.\pipe\icebow-sbx-{}-{seq}-{dir}-{nonce:016x}", std::process::id());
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

struct AttrListGuard(*mut std::ffi::c_void);

impl Drop for AttrListGuard {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_with_attributes(
    token: Option<HANDLE>,
    sec_caps: Option<&mut SecurityCapabilities>,
    app_path: &Path,
    cmdline: &str,
    clean_cwd: &Path,
    child_env: &BTreeMap<String, String>,
) -> Result<(PROCESS_INFORMATION, NamedPipeServer, NamedPipeServer, NamedPipeServer)> {
    let (stdin_srv, child_stdin) = create_stdio_pipe(true)?;
    let (stdout_srv, child_stdout) = create_stdio_pipe(false)?;
    let (stderr_srv, child_stderr) = create_stdio_pipe(false)?;

    let mut inherited_handles: [HANDLE; 3] = [child_stdin.raw(), child_stdout.raw(), child_stderr.raw()];
    let attr_count: u32 = if sec_caps.is_some() { 2 } else { 1 };

    let mut attr_size: usize = 0;
    unsafe {
        InitializeProcThreadAttributeList(ptr::null_mut(), attr_count, 0, &mut attr_size);
    }
    if attr_size == 0 {
        bail!("InitializeProcThreadAttributeList size query failed: {}", std::io::Error::last_os_error());
    }
    let words = attr_size.div_ceil(std::mem::size_of::<usize>());
    let mut attr_storage: Vec<usize> = vec![0; words];
    let attr_list = attr_storage.as_mut_ptr().cast();
    let init_ok = unsafe { InitializeProcThreadAttributeList(attr_list, attr_count, 0, &mut attr_size) };
    if init_ok == 0 {
        bail!("InitializeProcThreadAttributeList failed: {}", std::io::Error::last_os_error());
    }
    let _attr_guard = AttrListGuard(attr_list);

    let upd_handles = unsafe {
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
    if upd_handles == 0 {
        bail!("UpdateProcThreadAttribute(HANDLE_LIST) failed: {}", std::io::Error::last_os_error());
    }

    if let Some(caps) = sec_caps {
        let upd_caps = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES_VAL,
                ptr::from_mut(caps).cast(),
                std::mem::size_of::<SecurityCapabilities>(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if upd_caps == 0 {
            bail!("UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed: {}", std::io::Error::last_os_error());
        }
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
    let mut cmd_wide = to_wide_str(cmdline);
    let cwd_wide = to_wide_os(clean_cwd.as_os_str());
    let env_wide = build_env_block(child_env);
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED;

    let created = match token {
        Some(tok) => unsafe {
            CreateProcessAsUserW(
                tok,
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
        },
        None => unsafe {
            CreateProcessW(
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
        },
    };
    let create_err = std::io::Error::last_os_error();

    drop(child_stdin);
    drop(child_stdout);
    drop(child_stderr);

    if created == 0 {
        bail!("CreateProcess(`{}`) failed: {create_err}", app_path.display());
    }
    Ok((pi, stdin_srv, stdout_srv, stderr_srv))
}

pub(super) fn spawn_sandboxed(cfg: &SpawnConfig<'_>) -> Result<SpawnedChild> {
    let host_sids = inspect_current_process_sids()?;
    let fs_mode = FsMode::parse(&cfg.permissions.filesystem);
    let net_blocked = !cfg.permissions.network.is_allowed();

    // Build clean child environment (TEMP/TMP/TMPDIR redirected into isolated `data_dir\.tmp`).
    let clean_data = strip_verbatim_prefix(cfg.paths.data_dir);
    let sandbox_tmp = clean_data.join(".tmp");
    std::fs::create_dir_all(&sandbox_tmp)
        .with_context(|| format!("could not create plugin sandbox temp dir {}", sandbox_tmp.display()))?;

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
        insert_env_ci(&mut child_env, "ICEBOW_WORKSPACE_ROOTS", roots_json);
    }
    for (k, v) in cfg.env {
        insert_env_ci(&mut child_env, k, v.clone());
    }
    for (k, v) in cfg.extra_env {
        insert_env_ci(&mut child_env, k, v.clone());
    }

    let clean_cwd = strip_verbatim_prefix(cfg.current_dir);
    let resolved = resolve_program(cfg.program, &clean_cwd, &child_env)?;
    if is_node_exe(&resolved) {
        // Never allow untrusted `NODE_OPTIONS` to inject `--import`/`--require` or weaken `--permission`.
        let node_opt_keys: Vec<String> =
            child_env.keys().filter(|k| k.eq_ignore_ascii_case("NODE_OPTIONS")).cloned().collect();
        for k in node_opt_keys {
            child_env.remove(&k);
        }
    }
    let job = create_hardened_job()?;

    // 1. Prefer kernel AppContainer (`CapabilityCount = 0`) for non-Node native binaries when
    //    `network` is blocked and `filesystem == "none"`. Node.js is excluded because Node's
    //    startup `realpathSync` calls `lstat` on `C:\` and `%USERPROFILE%`, which AppContainer
    //    denies without mutating host ACLs; Node.js uses the Low-IL Restricted-SID sandbox +
    //    read-only `.icebow-no-net.cjs` preload below.
    let try_ac = net_blocked
        && fs_mode == FsMode::None
        && !is_node_exe(&resolved)
        && !is_batch_script(&resolved)
        && is_system_accessible_exe(&resolved, cfg.paths.plugin_dir)
        && args_stay_within_plugin(cfg.args, cfg.paths.plugin_dir, cfg.paths.data_dir);

    let mut spawned_opt = None;
    if try_ac && let Some((ac_guard, ac_sid_str)) = ensure_appcontainer_sid(cfg.plugin_id, cfg.paths.icebow_home) {
        {
            let _acl_guard = ACL_SEAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            seal_icebow_home(cfg.paths.icebow_home, &host_sids, Some(&ac_sid_str))?;
            prepare_sandbox_writable_dirs(cfg.plugin_id, cfg.paths, &host_sids, Some(&ac_sid_str))?;
        }
        let (app_path, cmdline) = build_windows_cmdline(&resolved, cfg.args, &child_env);
        let mut caps = SecurityCapabilities {
            app_container_sid: ac_guard.0,
            capabilities: ptr::null_mut(),
            capability_count: 0,
            reserved: 0,
        };
        if let Ok(res) = spawn_with_attributes(None, Some(&mut caps), &app_path, &cmdline, &clean_cwd, &child_env) {
            spawned_opt = Some(res);
        }
    }

    // 2. Per-plugin Restricted-SID Low-Integrity token fallback (or primary mode for Node.js,
    //    permitted network, or `worktree_read` accessing user repositories without mutating ACLs).
    let (pi, stdin_srv, stdout_srv, stderr_srv) = match spawned_opt {
        Some(ok) => ok,
        None => {
            let mut effective_args: Vec<String> = cfg.args.to_vec();
            {
                let _acl_guard = ACL_SEAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let mut preload_path = None;
                if net_blocked {
                    if is_node_exe(&resolved) {
                        preload_path = Some(ensure_node_no_net_preload(cfg.paths.icebow_home)?);
                    } else {
                        bail!(
                            "Plugin `{}` requests `permissions.network: false` with native executable `{}` in a configuration where Windows AppContainer network isolation cannot launch it; refusing to run with open WinSock unless `{SANDBOX_ENV}=off` is set explicitly.",
                            cfg.plugin_id,
                            resolved.display()
                        );
                    }
                }
                if is_node_exe(&resolved) {
                    let mut prefix =
                        build_node_permission_args(&resolved, cfg, fs_mode, net_blocked, preload_path.as_deref());
                    if let Some(ref preload) = preload_path {
                        prefix.push("--require".to_owned());
                        prefix.push(preload.to_string_lossy().into_owned());
                    }
                    if !prefix.is_empty() {
                        prefix.extend(effective_args);
                        effective_args = prefix;
                    }
                }
                seal_icebow_home(cfg.paths.icebow_home, &host_sids, None)?;
                prepare_sandbox_writable_dirs(cfg.plugin_id, cfg.paths, &host_sids, None)?;
            }
            let token = create_low_integrity_token(Some(cfg.plugin_id), Some(&host_sids))?;
            let (app_path, cmdline) = build_windows_cmdline(&resolved, &effective_args, &child_env);
            spawn_with_attributes(Some(token.raw()), None, &app_path, &cmdline, &clean_cwd, &child_env)?
        }
    };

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

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::host::plugins::manifest::{NetworkPermission, PermissionsSpec};

    #[test]
    fn parses_node_permission_flag_across_node_versions() {
        assert_eq!(parse_node_permission_flag("v24.22.3\r\n"), Some("--permission"));
        assert_eq!(parse_node_permission_flag("v22.13.0\n"), Some("--permission"));
        assert_eq!(parse_node_permission_flag("v22.12.0\n"), Some("--experimental-permission"));
        assert_eq!(parse_node_permission_flag("v20.11.1\n"), Some("--experimental-permission"));
        assert_eq!(parse_node_permission_flag("v18.19.0\n"), None);
    }

    #[tokio::test]
    async fn node_fs_none_net_blocked_prevents_worker_threads_binding_inspector_and_outside_reads() {
        let tmp = std::env::temp_dir().join(format!("icebow-win-escape-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins").join("escape-sim");
        let data_dir = icebow_home.join("plugins").join("data").join("escape-sim");
        let worktree_dir = icebow_home.join("worktrees").join("w1").join("repo");
        let attached_dir = icebow_home.join("attached").join("a1");
        let outside_user_dir = tmp.join("simulated-user-ssh");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&worktree_dir).unwrap();
        std::fs::create_dir_all(&attached_dir).unwrap();
        std::fs::create_dir_all(&outside_user_dir).unwrap();

        let wt_secret = worktree_dir.join("secret.env");
        let attached_secret = attached_dir.join("shot.txt");
        let outside_secret = outside_user_dir.join("id_rsa");
        std::fs::write(&wt_secret, "WT_SECRET=1").unwrap();
        std::fs::write(&attached_secret, "ATTACHED=1").unwrap();
        std::fs::write(&outside_secret, "PRIVATE_KEY").unwrap();

        std::fs::write(
            plugin_dir.join("server.mjs"),
            r#"import fs from 'node:fs';
import { Worker } from 'node:worker_threads';
import inspector from 'node:inspector';

const res = {
  workerBlocked: false,
  bindingBlocked: false,
  dlopenBlocked: false,
  inspectorBlocked: false,
  outsideReadBlocked: false,
  worktreeReadBlocked: false,
  attachedReadBlocked: false,
};

try {
  new Worker("require('node:net').createServer().listen(0);", { eval: true, execArgv: [] });
} catch {
  res.workerBlocked = true;
}
try {
  process.binding('tcp_wrap');
} catch {
  res.bindingBlocked = true;
}
try {
  process.dlopen({ exports: {} }, 'evil.node');
} catch {
  res.dlopenBlocked = true;
}
try {
  inspector.open(0, '127.0.0.1', false);
} catch {
  res.inspectorBlocked = true;
}
try {
  fs.readFileSync(process.env.PROBE_OUTSIDE, 'utf8');
} catch {
  res.outsideReadBlocked = true;
}
try {
  fs.readFileSync(process.env.PROBE_WT, 'utf8');
} catch {
  res.worktreeReadBlocked = true;
}
try {
  fs.readFileSync(process.env.PROBE_ATTACHED, 'utf8');
} catch {
  res.attachedReadBlocked = true;
}
process.stdout.write(JSON.stringify(res) + '\n');
"#,
        )
        .unwrap();

        let perms = PermissionsSpec {
            network: NetworkPermission::Blocked,
            filesystem: "none".into(),
            secrets: Vec::new(),
            auth: Vec::new(),
        };
        let roots = vec![icebow_home.join("worktrees")];
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &roots,
        };
        let mut env = BTreeMap::new();
        env.insert("NODE_OPTIONS".into(), "--import=data:text/javascript,console.log(1)".into());
        env.insert("PROBE_OUTSIDE".into(), outside_secret.to_string_lossy().into_owned());
        env.insert("PROBE_WT".into(), wt_secret.to_string_lossy().into_owned());
        env.insert("PROBE_ATTACHED".into(), attached_secret.to_string_lossy().into_owned());
        let extra = [("ICEBOW_PLUGIN_DATA_DIR", data_dir.to_string_lossy().into_owned())];
        let cfg = SpawnConfig {
            plugin_id: "escape-sim",
            program: "node",
            args: &["server.mjs".into()],
            current_dir: &plugin_dir,
            env: &env,
            extra_env: &extra,
            permissions: &perms,
            paths: &paths,
        };
        let mut child = spawn_sandboxed(&cfg).expect("spawn node escape probe");
        let mut stdout_text = String::new();
        let mut stderr_text = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            child.stdout.read_to_string(&mut stdout_text).await.unwrap();
            child.stderr.read_to_string(&mut stderr_text).await.unwrap();
        })
        .await
        .expect("escape probe must finish promptly");
        child.handle.kill_and_wait().await;
        drop(child.tree);

        let parsed: serde_json::Value = serde_json::from_str(stdout_text.trim())
            .unwrap_or_else(|e| panic!("invalid json `{stdout_text}` (stderr: `{stderr_text}`): {e}"));
        assert_eq!(parsed["workerBlocked"], true, "worker_threads execArgv:[] bypass must be blocked: {parsed}");
        assert_eq!(parsed["bindingBlocked"], true, "process.binding('tcp_wrap') must be blocked: {parsed}");
        assert_eq!(parsed["dlopenBlocked"], true, "process.dlopen must be blocked: {parsed}");
        assert_eq!(parsed["inspectorBlocked"], true, "inspector.open must be blocked: {parsed}");
        assert_eq!(parsed["outsideReadBlocked"], true, "outside user files must be unreadable under fs:none: {parsed}");
        assert_eq!(parsed["worktreeReadBlocked"], true, "worktrees must be unreadable under fs:none: {parsed}");
        assert_eq!(parsed["attachedReadBlocked"], true, "attached files must be unreadable under fs:none: {parsed}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn node_fs_none_net_blocked_runs_stdio_rpc_and_blocks_esm_network_and_spawn() {
        let tmp = std::env::temp_dir().join(format!("icebow-win-nonet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins").join("goals-sim");
        let data_dir = icebow_home.join("plugins").join("data").join("goals-sim");
        let sibling_data_dir = icebow_home.join("plugins").join("data").join("sibling");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&sibling_data_dir).unwrap();
        std::fs::write(icebow_home.join("icebowd.local"), "secret").unwrap();
        std::fs::write(sibling_data_dir.join("kv.json"), r#"{"k":"v"}"#).unwrap();

        std::fs::write(
            plugin_dir.join("server.mjs"),
            r#"import fs from 'node:fs';
import net from 'node:net';
import { request as httpRequest } from 'node:http';
import { spawn as cpSpawn } from 'node:child_process';
import { createInterface } from 'node:readline';

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async (line) => {
  const msg = JSON.parse(line);
  const res = {
    echo: msg.ping,
    dataRealpathOk: false,
    netBlocked: false,
    httpBlocked: false,
    fetchBlocked: false,
    spawnBlocked: false,
    siblingBlocked: false,
    localBlocked: false,
  };
  try {
    res.dataRealpathOk = Boolean(fs.realpathSync(process.env.ICEBOW_PLUGIN_DATA_DIR));
  } catch {}
  try {
    await new Promise((resolve, reject) => {
      const srv = net.createServer();
      srv.once('error', reject);
      srv.listen(0, '127.0.0.1', () => srv.close(() => resolve()));
    });
  } catch (e) {
    res.netBlocked = e.code === 'EACCES';
  }
  try {
    httpRequest('http://127.0.0.1:1');
  } catch (e) {
    res.httpBlocked = e.code === 'EACCES';
  }
  try {
    await fetch('http://127.0.0.1:1');
  } catch (e) {
    res.fetchBlocked = e.code === 'EACCES';
  }
  try {
    cpSpawn('cmd.exe', ['/c', 'echo', 'hi']);
  } catch (e) {
    res.spawnBlocked = e.code === 'EACCES';
  }
  try {
    fs.readFileSync(process.env.PROBE_SIBLING, 'utf8');
  } catch {
    res.siblingBlocked = true;
  }
  try {
    fs.readFileSync(process.env.PROBE_LOCAL, 'utf8');
  } catch {
    res.localBlocked = true;
  }
  process.stdout.write(JSON.stringify(res) + '\n');
  process.exit(0);
});
"#,
        )
        .unwrap();

        let perms = PermissionsSpec {
            network: NetworkPermission::Blocked,
            filesystem: "none".into(),
            secrets: Vec::new(),
            auth: Vec::new(),
        };
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        let mut env = BTreeMap::new();
        env.insert("PROBE_SIBLING".into(), sibling_data_dir.join("kv.json").to_string_lossy().into_owned());
        env.insert("PROBE_LOCAL".into(), icebow_home.join("icebowd.local").to_string_lossy().into_owned());
        let extra = [("ICEBOW_PLUGIN_DATA_DIR", data_dir.to_string_lossy().into_owned())];
        let cfg = SpawnConfig {
            plugin_id: "goals-sim",
            program: "node",
            args: &["server.mjs".into()],
            current_dir: &plugin_dir,
            env: &env,
            extra_env: &extra,
            permissions: &perms,
            paths: &paths,
        };
        let mut child = spawn_sandboxed(&cfg).expect("spawn node fs=none net=blocked");
        child.stdin.write_all(b"{\"ping\":\"pong\"}\n").await.unwrap();
        child.stdin.flush().await.unwrap();

        let mut stdout_text = String::new();
        let mut stderr_text = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            child.stdout.read_to_string(&mut stdout_text).await.unwrap();
            child.stderr.read_to_string(&mut stderr_text).await.unwrap();
        })
        .await
        .expect("node plugin must reply promptly without timing out");
        child.handle.kill_and_wait().await;
        drop(child.tree);

        let parsed: serde_json::Value = serde_json::from_str(stdout_text.trim())
            .unwrap_or_else(|e| panic!("invalid json `{stdout_text}` (stderr: `{stderr_text}`): {e}"));
        assert_eq!(parsed["echo"], "pong");
        assert_eq!(parsed["dataRealpathOk"], true, "realpathSync(ICEBOW_PLUGIN_DATA_DIR) must succeed: {parsed}");
        assert_eq!(parsed["netBlocked"], true, "net.Server.listen must be blocked: {parsed}");
        assert_eq!(parsed["httpBlocked"], true, "ESM http.request must be blocked: {parsed}");
        assert_eq!(parsed["fetchBlocked"], true, "globalThis.fetch must be blocked: {parsed}");
        assert_eq!(parsed["spawnBlocked"], true, "ESM child_process.spawn must be blocked: {parsed}");
        assert_eq!(parsed["siblingBlocked"], true, "sibling plugin data must stay sealed: {parsed}");
        assert_eq!(parsed["localBlocked"], true, "icebowd.local must stay sealed: {parsed}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn concurrent_spawns_do_not_race_or_stall_with_worktrees_present() {
        let tmp = std::env::temp_dir().join(format!("icebow-win-concurrent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let worktree_dir = icebow_home.join("worktrees").join("w1").join("repo");
        std::fs::create_dir_all(&worktree_dir).unwrap();
        std::fs::write(worktree_dir.join("file.txt"), "repo").unwrap();

        let ids = ["goals", "linear", "preview-tunnel", "repo-memory"];
        for id in ids {
            let pdir = icebow_home.join("plugins").join(id);
            let ddir = icebow_home.join("plugins").join("data").join(id);
            std::fs::create_dir_all(&pdir).unwrap();
            std::fs::create_dir_all(&ddir).unwrap();
            std::fs::write(pdir.join("ping.mjs"), format!("process.stdout.write('{id}\\n');\n")).unwrap();
        }

        let mut tasks = Vec::new();
        for (idx, id) in ids.into_iter().enumerate() {
            let ah = icebow_home.clone();
            tasks.push(tokio::spawn(async move {
                let pdir = ah.join("plugins").join(id);
                let ddir = ah.join("plugins").join("data").join(id);
                let perms = PermissionsSpec {
                    network: if idx % 2 == 0 { NetworkPermission::Blocked } else { NetworkPermission::Unrestricted },
                    filesystem: "none".into(),
                    secrets: Vec::new(),
                    auth: Vec::new(),
                };
                let paths = SandboxPaths { icebow_home: &ah, plugin_dir: &pdir, data_dir: &ddir, workspace_roots: &[] };
                let env = BTreeMap::new();
                let extra = [("ICEBOW_PLUGIN_DATA_DIR", ddir.to_string_lossy().into_owned())];
                let cfg = SpawnConfig {
                    plugin_id: id,
                    program: "node",
                    args: &["ping.mjs".into()],
                    current_dir: &pdir,
                    env: &env,
                    extra_env: &extra,
                    permissions: &perms,
                    paths: &paths,
                };
                let mut child = spawn_sandboxed(&cfg)?;
                let mut out = String::new();
                let mut err = String::new();
                child.stdout.read_to_string(&mut out).await?;
                child.stderr.read_to_string(&mut err).await?;
                child.handle.kill_and_wait().await;
                drop(child.tree);
                anyhow::ensure!(out.trim() == id, "plugin `{id}` got stdout={out:?} stderr={err:?}");
                Ok::<(), anyhow::Error>(())
            }));
        }

        for task in tasks {
            tokio::time::timeout(std::time::Duration::from_secs(10), task)
                .await
                .expect("concurrent spawn must not time out")
                .unwrap()
                .unwrap();
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod legacy_appcontainer_ace_tests {
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::host::plugins::manifest::{NetworkPermission, PermissionsSpec};

    const LEGACY_AC_SID: &str = "S-1-15-2-1732125029-1172485447-455639235-2602297491-614206955-1411567730-2610280474";

    #[test]
    fn strips_only_explicit_appcontainer_aces() {
        let sddl = format!(
            "D:PAI(A;OICI;FA;;;SY)(A;;0x100020;;;{LEGACY_AC_SID})(A;OICIID;FA;;;{LEGACY_AC_SID})(A;;0x100020;;;S-1-15-3-1024-1)(A;;0x100020;;;AC)"
        );
        let stripped = without_appcontainer_aces(&sddl).expect("explicit AppContainer ACE must be removed");
        assert_eq!(
            stripped,
            format!(
                "D:PAI(A;OICI;FA;;;SY)(A;OICIID;FA;;;{LEGACY_AC_SID})(A;;0x100020;;;S-1-15-3-1024-1)(A;;0x100020;;;AC)"
            )
        );
        assert!(dacl_is_protected(&stripped));
        assert!(!dacl_is_protected("D:AI(A;OICIID;FA;;;SY)"));
        assert_eq!(without_appcontainer_aces("D:AI(A;OICIID;FA;;;SY)"), None);
    }

    /// Earlier builds left `(A;;0x100020;;;<AppContainer SID>)` on `<ICEBOW_HOME>` and
    /// `<ICEBOW_HOME>\plugins`, which made Node's startup `realpathSync` fail with `EPERM` under the
    /// Restricted-SID token.
    #[tokio::test]
    async fn node_plugin_starts_when_home_has_legacy_appcontainer_ace() {
        let tmp = std::env::temp_dir().join(format!("icebow-win-legacy-ac-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let icebow_home = tmp.join("icebow-home");
        let plugin_dir = icebow_home.join("plugins").join("legacy-sim");
        let data_dir = icebow_home.join("plugins").join("data").join("legacy-sim");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(plugin_dir.join("server.mjs"), "process.stdout.write('ready\\n');\n").unwrap();

        let host_sids = inspect_current_process_sids().unwrap();
        let poisoned = format!(
            "D:P{}(A;OICI;FA;;;{})(A;;0x100020;;;{LEGACY_AC_SID})",
            build_host_full_access_aces(&host_sids),
            host_sids.user_sid
        );
        for dir in [&icebow_home, &icebow_home.join("plugins")] {
            set_protected_dacl_and_sacl_in_home(&icebow_home, dir, &poisoned).unwrap();
        }

        let perms = PermissionsSpec {
            network: NetworkPermission::Blocked,
            filesystem: "none".into(),
            secrets: Vec::new(),
            auth: Vec::new(),
        };
        let paths = SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &plugin_dir,
            data_dir: &data_dir,
            workspace_roots: &[],
        };
        let env = BTreeMap::new();
        let cfg = SpawnConfig {
            plugin_id: "legacy-sim",
            program: "node",
            args: &["server.mjs".into()],
            current_dir: &plugin_dir,
            env: &env,
            extra_env: &[],
            permissions: &perms,
            paths: &paths,
        };
        let mut child = spawn_sandboxed(&cfg).expect("spawn node plugin");
        let mut stdout_text = String::new();
        let mut stderr_text = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            child.stdout.read_to_string(&mut stdout_text).await.unwrap();
            child.stderr.read_to_string(&mut stderr_text).await.unwrap();
        })
        .await
        .expect("node plugin must exit promptly");
        child.handle.kill_and_wait().await;
        drop(child.tree);
        let _ = std::fs::remove_dir_all(&tmp);

        assert_eq!(stdout_text.trim(), "ready", "node plugin failed to start (stderr: `{stderr_text}`)");
    }
}
