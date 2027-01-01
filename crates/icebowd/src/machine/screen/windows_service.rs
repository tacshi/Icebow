//! Windows `NT AUTHORITY\SYSTEM` screen service (`IcebowScreen`) and active-session worker
//! (`icebowd screen-helper`) for viewing and controlling UAC Secure Desktop prompts, elevated
//! Administrator windows, and the Windows lock screen.
//!
//! Architecture:
//! 1. `IcebowScreen` runs as a `LocalSystem` Windows Service in Session 0 from a locked-down copy
//!    of `icebowd.exe` in `%ProgramData%\Icebow\ScreenService\icebowd.exe` (writable only by
//!    `SYSTEM` and `Administrators`).
//! 2. It serves a local-only named pipe (`\\.\pipe\icebow-screen-v1`, `PIPE_REJECT_REMOTE_CLIENTS`)
//!    whose DACL permits only `SYSTEM`, `Administrators`, and the authorized user SID, and verifies
//!    every connecting client's PID image path against `HKLM\SOFTWARE\Icebow\ScreenService` and its
//!    WTS session against `WTSGetActiveConsoleSessionId()`.
//! 3. On demand, the service duplicates its `SYSTEM` token, sets `TokenSessionId` to the active
//!    console session and `TokenUIAccess = 1`, and spawns `icebowd.exe screen-helper <worker-pipe>`
//!    into `winsta0\default` via `CreateProcessAsUserW`.
//! 4. Inside the active console session, `screen-helper` dynamically attaches its thread to the
//!    active input desktop (`OpenInputDesktop` + `SetThreadDesktop`, covering both `Default` and
//!    `Winlogon` Secure Desktop) and performs screen capture and `SendInput` with System integrity
//!    and UIAccess.

use std::{
    ffi::{OsStr, c_void},
    io::{self, Read, Write},
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicPtr, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS, GENERIC_READ, GENERIC_WRITE,
        GetLastError, HANDLE, INVALID_HANDLE_VALUE, LUID, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, AdjustTokenPrivileges,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
        },
        DACL_SECURITY_INFORMATION, DuplicateTokenEx, GROUP_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorDacl,
        GetSecurityDescriptorGroup, GetSecurityDescriptorOwner, GetSidSubAuthority, GetSidSubAuthorityCount,
        GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_PRIVILEGE_ENABLED, SECURITY_ATTRIBUTES,
        SecurityIdentification, SetTokenInformation, TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_ELEVATION,
        TOKEN_MANDATORY_LABEL, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenIntegrityLevel,
        TokenPrimary, TokenSessionId, TokenUIAccess, TokenUser,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
        SYNCHRONIZE, WRITE_DAC, WRITE_OWNER, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
        },
        Registry::{
            HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey,
            RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
        },
        RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
        Services::{
            ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService, OpenSCManagerW,
            OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
            SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
            SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL,
            SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP,
            SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
            StartServiceCtrlDispatcherW, StartServiceW,
        },
        Threading::{
            CREATE_NO_WINDOW, CreateEventW, CreateProcessAsUserW, GetCurrentProcess, GetCurrentProcessId,
            GetExitCodeProcess, INFINITE, NORMAL_PRIORITY_CLASS, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, STARTUPINFOW, SetEvent, TerminateProcess,
            WaitForMultipleObjects, WaitForSingleObject,
        },
    },
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_HIDE,
    },
};

use super::windows_ipc::{
    HelperRequest, HelperResponse, PROTOCOL_VERSION, PUBLIC_PIPE_NAME, ace_grants_unprivileged_mutation,
    canonical_windows_path, client_path_matches, host_process_protection_sddl, is_privileged_windows_sid, is_valid_sid,
    public_pipe_sddl, read_frame, service_binary_sddl, worker_pipe_sddl, write_frame,
};

const ACCESS_ALLOWED_ACE_TYPE_U8: u8 = 0;
const SECURITY_MANDATORY_MEDIUM_RID_U32: u32 = 0x0000_2000;

const SERVICE_NAME: &str = "IcebowScreen";
const SERVICE_DISPLAY_NAME: &str = "Icebow Screen Service";
const REG_SUBKEY: &str = r"SOFTWARE\Icebow\ScreenService";
const REG_ALLOWED_HOST: &str = "AllowedHostPath";
const REG_ALLOWED_SID: &str = "AllowedUserSid";

const AVAILABILITY_TTL: Duration = Duration::from_secs(2);
const MAX_CONCURRENT_CLIENTS: usize = 16;
const PIPE_BUF_SIZE: u32 = 64 * 1024;
const WORKER_CONNECT_TIMEOUT_MS: u32 = 5_000;
const PIPE_WAIT_TIMEOUT_MS: u32 = 1_000;
const WORKER_IO_TIMEOUT_MS: u32 = 10_000;

static CLIENT_PIPE: Mutex<Option<SyncPipe>> = Mutex::new(None);
static AVAILABILITY_CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);

static SERVICE_STATUS_HANDLE_CELL: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static SERVICE_STOP_EVENT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn wide_null(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

struct OwnedHandle(HANDLE);

// Win32 handles (events, processes, pipes, tokens) are kernel objects valid across threads.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn new(raw: HANDLE) -> Option<Self> {
        (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then_some(Self(raw))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct OwnedScHandle(SC_HANDLE);

impl OwnedScHandle {
    fn new(raw: SC_HANDLE) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    fn raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for OwnedScHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn from_sddl(sddl: &str) -> Result<Self> {
        let wide = wide_null(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut())
        };
        if ok == 0 || sd.is_null() {
            bail!("ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {}", io::Error::last_os_error());
        }
        Ok(Self(sd))
    }

    fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }

    fn apply_owner_and_protected_dacl_to_file(&self, path: &Path) -> Result<()> {
        let mut dacl_present = 0;
        let mut dacl_defaulted = 0;
        let mut dacl: *mut ACL = null_mut();
        if unsafe { GetSecurityDescriptorDacl(self.0, &mut dacl_present, &mut dacl, &mut dacl_defaulted) } == 0
            || dacl_present == 0
        {
            bail!("GetSecurityDescriptorDacl failed: {}", io::Error::last_os_error());
        }
        let mut owner: *mut c_void = null_mut();
        let mut owner_defaulted = 0;
        let _ = unsafe { GetSecurityDescriptorOwner(self.0, &mut owner, &mut owner_defaulted) };
        let mut group: *mut c_void = null_mut();
        let mut group_defaulted = 0;
        let _ = unsafe { GetSecurityDescriptorGroup(self.0, &mut group, &mut group_defaulted) };

        let mut flags = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if !owner.is_null() {
            flags |= OWNER_SECURITY_INFORMATION;
        }
        if !group.is_null() {
            flags |= GROUP_SECURITY_INFORMATION;
        }
        let wide = wide_path(path);
        let rc = unsafe { SetNamedSecurityInfoW(wide.as_ptr(), SE_FILE_OBJECT, flags, owner, group, dacl, null()) };
        if rc != 0 {
            bail!("SetNamedSecurityInfoW({}) failed (error {rc})", path.display());
        }
        Ok(())
    }

    fn apply_to_kernel_object(&self, handle: HANDLE) -> Result<()> {
        let mut dacl_present = 0;
        let mut dacl_defaulted = 0;
        let mut dacl: *mut ACL = null_mut();
        if unsafe { GetSecurityDescriptorDacl(self.0, &mut dacl_present, &mut dacl, &mut dacl_defaulted) } == 0
            || dacl_present == 0
        {
            bail!("GetSecurityDescriptorDacl failed: {}", io::Error::last_os_error());
        }
        let mut owner: *mut c_void = null_mut();
        let mut owner_defaulted = 0;
        let _ = unsafe { GetSecurityDescriptorOwner(self.0, &mut owner, &mut owner_defaulted) };
        let mut group: *mut c_void = null_mut();
        let mut group_defaulted = 0;
        let _ = unsafe { GetSecurityDescriptorGroup(self.0, &mut group, &mut group_defaulted) };

        let mut flags = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if !owner.is_null() {
            flags |= OWNER_SECURITY_INFORMATION;
        }
        if !group.is_null() {
            flags |= GROUP_SECURITY_INFORMATION;
        }
        let rc = unsafe { SetSecurityInfo(handle, SE_KERNEL_OBJECT, flags, owner, group, dacl, null()) };
        if rc != 0 {
            bail!("SetSecurityInfo(process) failed (error {rc})");
        }
        Ok(())
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

struct SyncPipe(OwnedHandle);

impl SyncPipe {
    fn connect(pipe_name: &str, timeout_ms: u32) -> Result<Self> {
        let wide = wide_null(pipe_name);
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        loop {
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if let Some(owned) = OwnedHandle::new(handle) {
                return Ok(Self(owned));
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY && Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(Instant::now()).as_millis().min(250) as u32;
                let _ = unsafe { WaitNamedPipeW(wide.as_ptr(), remaining.max(50)) };
                continue;
            }
            bail!("could not connect to {pipe_name} (error {err})");
        }
    }
}

impl Read for SyncPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut read = 0u32;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { ReadFile(self.0.raw(), buf.as_mut_ptr(), len, &mut read, null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(read as usize)
    }
}

impl Write for SyncPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0u32;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { WriteFile(self.0.raw(), buf.as_ptr(), len, &mut written, null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = unsafe { FlushFileBuffers(self.0.raw()) };
        Ok(())
    }
}

/// Overlapped Win32 named pipe handle supporting clean cancellation on service stop or timeout.
struct OverlappedPipe {
    handle: OwnedHandle,
    read_event: OwnedHandle,
    write_event: OwnedHandle,
    stop_event: HANDLE,
    timeout_ms: u32,
    disconnect_on_drop: bool,
}

unsafe impl Send for OverlappedPipe {}

impl OverlappedPipe {
    fn new(handle: OwnedHandle, stop_event: HANDLE, timeout_ms: u32, disconnect_on_drop: bool) -> Result<Self> {
        let read_event = create_manual_event()?;
        let write_event = create_manual_event()?;
        Ok(Self { handle, read_event, write_event, stop_event, timeout_ms, disconnect_on_drop })
    }

    fn raw(&self) -> HANDLE {
        self.handle.raw()
    }

    fn wait_overlapped(&self, event: HANDLE, overlapped: &OVERLAPPED) -> io::Result<usize> {
        let wait_rc = if !self.stop_event.is_null() {
            let handles = [self.stop_event, event];
            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, self.timeout_ms) }
        } else {
            unsafe { WaitForSingleObject(event, self.timeout_ms) }
        };
        let completed =
            if !self.stop_event.is_null() { wait_rc == WAIT_OBJECT_0 + 1 } else { wait_rc == WAIT_OBJECT_0 };
        if !completed {
            unsafe {
                CancelIoEx(self.handle.raw(), overlapped);
                let mut ignored = 0u32;
                let _ = GetOverlappedResult(self.handle.raw(), overlapped, &mut ignored, 1);
            }
            if wait_rc == WAIT_TIMEOUT {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "screen helper pipe timed out"));
            }
            return Err(io::Error::new(io::ErrorKind::Interrupted, "screen service stopping"));
        }
        let mut transferred = 0u32;
        if unsafe { GetOverlappedResult(self.handle.raw(), overlapped, &mut transferred, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(transferred as usize)
    }
}

impl Drop for OverlappedPipe {
    fn drop(&mut self) {
        if self.disconnect_on_drop {
            unsafe { DisconnectNamedPipe(self.handle.raw()) };
        }
    }
}

impl Read for OverlappedPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.read_event.raw();
        let mut read = 0u32;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { ReadFile(self.handle.raw(), buf.as_mut_ptr(), len, &mut read, &mut overlapped) };
        if ok != 0 {
            return Ok(read as usize);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        self.wait_overlapped(self.read_event.raw(), &overlapped)
    }
}

impl Write for OverlappedPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.write_event.raw();
        let mut written = 0u32;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { WriteFile(self.handle.raw(), buf.as_ptr(), len, &mut written, &mut overlapped) };
        if ok != 0 {
            return Ok(written as usize);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        self.wait_overlapped(self.write_event.raw(), &overlapped)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn create_manual_event() -> Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| anyhow!("CreateEventW failed: {}", io::Error::last_os_error()))
}

fn current_session_id() -> u32 {
    let mut session = 0u32;
    let _ = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    session
}

fn query_process_image_path(pid: u32) -> Option<String> {
    let process = OwnedHandle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(process.raw(), 0, buffer.as_mut_ptr(), &mut len) };
    (ok != 0 && len > 0).then(|| String::from_utf16_lossy(&buffer[..len as usize]))
}

fn sid_ptr_to_string(sid: *mut c_void) -> Result<String> {
    if sid.is_null() {
        bail!("null SID pointer");
    }
    let mut sid_ptr: *mut u16 = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_ptr) } == 0 || sid_ptr.is_null() {
        bail!("ConvertSidToStringSidW failed: {}", io::Error::last_os_error());
    }
    let mut len = 0usize;
    while len < 256 && unsafe { *sid_ptr.add(len) } != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid_ptr, len) });
    unsafe { LocalFree(sid_ptr.cast()) };
    if !is_valid_sid(&text) {
        bail!("unexpected SID format: {text}");
    }
    Ok(text)
}

fn token_user_sid(token: HANDLE) -> Result<String> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed) };
    if needed == 0 {
        bail!("GetTokenInformation(TokenUser) returned zero size");
    }
    let mut buf = vec![0u8; needed as usize];
    if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
        bail!("GetTokenInformation(TokenUser) failed: {}", io::Error::last_os_error());
    }
    let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    sid_ptr_to_string(user.User.Sid)
}

fn token_integrity_rid(token: HANDLE) -> Result<u32> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenIntegrityLevel, null_mut(), 0, &mut needed) };
    if needed == 0 {
        bail!("GetTokenInformation(TokenIntegrityLevel) returned zero size");
    }
    let mut buf = vec![0u8; needed as usize];
    if unsafe { GetTokenInformation(token, TokenIntegrityLevel, buf.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
        bail!("GetTokenInformation(TokenIntegrityLevel) failed: {}", io::Error::last_os_error());
    }
    let label = unsafe { &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    if label.Label.Sid.is_null() {
        bail!("missing token integrity SID");
    }
    let count_ptr = unsafe { GetSidSubAuthorityCount(label.Label.Sid) };
    if count_ptr.is_null() {
        bail!("GetSidSubAuthorityCount failed");
    }
    let count = u32::from(unsafe { *count_ptr });
    if count == 0 {
        bail!("empty token integrity SID");
    }
    let rid_ptr = unsafe { GetSidSubAuthority(label.Label.Sid, count - 1) };
    if rid_ptr.is_null() {
        bail!("GetSidSubAuthority failed");
    }
    Ok(unsafe { *rid_ptr })
}

fn current_user_sid() -> Result<String> {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        bail!("OpenProcessToken failed: {}", io::Error::last_os_error());
    }
    let token = OwnedHandle::new(token).ok_or_else(|| anyhow!("invalid process token"))?;
    token_user_sid(token.raw())
}

fn reject_reparse_point(path: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0) {
                bail!("refusing reparse point or symlink at {}", path.display());
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("could not inspect {}", path.display())),
    }
}

/// Verifies that `exe` (`AllowedHostPath`), its immediate folder, and every ancestor directory up
/// to the volume root contain no reparse points and are owned and writable exclusively by
/// `NT AUTHORITY\SYSTEM`, `BUILTIN\Administrators`, or `NT SERVICE\TrustedInstaller`.
fn verify_admin_only_executable_path(exe: &Path) -> Result<()> {
    let clean = crate::machine::disk::access::strip_verbatim_prefix(exe);
    if !clean.is_file() {
        bail!("executable does not exist: {}", clean.display());
    }
    let mut depth = 0usize;
    let mut cur = Some(clean.as_path());
    while let Some(target) = cur {
        reject_reparse_point(target)?;
        let wide = wide_path(target);
        let mut owner_sid: *mut c_void = null_mut();
        let mut dacl: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner_sid,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        if rc != 0 || sd.is_null() {
            bail!("could not inspect security descriptor of {} (error {rc})", target.display());
        }
        let check_res = (|| -> Result<()> {
            let owner_str = sid_ptr_to_string(owner_sid)?;
            if !is_privileged_windows_sid(&owner_str) {
                bail!(
                    "Icebow must be installed in an Administrator-protected folder (such as C:\\Program Files\\Icebow) before enabling Admin & UAC prompts ({} is owned by {owner_str}).",
                    target.display()
                );
            }
            if dacl.is_null() {
                bail!("refusing path with unprotected null DACL: {}", target.display());
            }
            let is_higher_ancestor = depth >= 2;
            let ace_count = u32::from(unsafe { (*dacl).AceCount });
            for idx in 0..ace_count {
                let mut ace_ptr: *mut c_void = null_mut();
                if unsafe { GetAce(dacl, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                    bail!("GetAce failed on {}", target.display());
                }
                let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
                if header.AceType != ACCESS_ALLOWED_ACE_TYPE_U8 {
                    continue;
                }
                let allowed = ace_ptr.cast::<ACCESS_ALLOWED_ACE>();
                let mask = unsafe { std::ptr::addr_of!((*allowed).Mask).read() };
                let sid_ptr = unsafe { std::ptr::addr_of!((*allowed).SidStart).cast_mut().cast::<c_void>() };
                let Ok(sid_str) = sid_ptr_to_string(sid_ptr) else {
                    continue;
                };
                if ace_grants_unprivileged_mutation(&sid_str, header.AceFlags, mask, is_higher_ancestor) {
                    bail!(
                        "Icebow must be installed in an Administrator-protected folder (such as C:\\Program Files\\Icebow) before enabling Admin & UAC prompts ({} is writable by {sid_str}).",
                        target.display()
                    );
                }
            }
            Ok(())
        })();
        unsafe { LocalFree(sd) };
        check_res?;

        let next = target.parent().filter(|p| !p.as_os_str().is_empty() && *p != target);
        cur = next;
        depth += 1;
    }
    Ok(())
}

fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let Some(token) = OwnedHandle::new(token) else { return false };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

fn program_data_base_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

fn service_parent_dir() -> PathBuf {
    program_data_base_dir().join("Icebow")
}

fn service_install_dir() -> PathBuf {
    service_parent_dir().join("ScreenService")
}

fn service_binary_path() -> PathBuf {
    service_install_dir().join("icebowd.exe")
}

fn write_registry_config(host_exe: &Path, user_sid: &str) -> Result<()> {
    let subkey = wide_null(REG_SUBKEY);
    let mut key: HKEY = null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut key,
            null_mut(),
        )
    };
    if rc != 0 || key.is_null() {
        bail!("could not open HKLM\\{REG_SUBKEY} (error {rc})");
    }
    let set_sz = |name: &str, value: &str| -> Result<()> {
        let name_w = wide_null(name);
        let value_w = wide_null(value);
        let bytes = (value_w.len() * size_of::<u16>()) as u32;
        let rc = unsafe { RegSetValueExW(key, name_w.as_ptr(), 0, REG_SZ, value_w.as_ptr().cast(), bytes) };
        if rc != 0 {
            bail!("could not write registry value {name} (error {rc})");
        }
        Ok(())
    };
    let canonical = canonical_windows_path(&host_exe.to_string_lossy());
    let res = set_sz(REG_ALLOWED_HOST, &canonical).and_then(|()| set_sz(REG_ALLOWED_SID, user_sid));
    unsafe { RegCloseKey(key) };
    res
}

fn read_registry_sz(name: &str) -> Option<String> {
    let subkey = wide_null(REG_SUBKEY);
    let value = wide_null(name);
    let mut buf = [0u16; 1024];
    let mut bytes = (buf.len() * size_of::<u16>()) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if rc != 0 || bytes < 2 {
        return None;
    }
    let units = (bytes as usize / 2).min(buf.len());
    let len = buf[..units].iter().position(|&u| u == 0).unwrap_or(units);
    let text = String::from_utf16_lossy(&buf[..len]);
    (!text.is_empty()).then_some(text)
}

fn delete_registry_config() {
    let subkey = wide_null(REG_SUBKEY);
    let _ = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, subkey.as_ptr()) };
}

fn quote_win_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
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
    out
}

fn run_elevated_self(args: &[String], wait: bool) -> Result<()> {
    let exe = std::env::current_exe().context("could not find icebowd.exe")?;
    let verb = wide_null("runas");
    let file = wide_path(&exe);
    let joined = args.iter().map(|a| quote_win_arg(a)).collect::<Vec<_>>().join(" ");
    let params = wide_null(&joined);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC | if wait { SEE_MASK_NOCLOSEPROCESS } else { 0 };
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_CANCELLED {
            bail!("Administrator confirmation was cancelled.");
        }
        bail!("Windows would not start the elevated installer (error {err}).");
    }
    if wait && let Some(proc_handle) = OwnedHandle::new(info.hProcess) {
        let _ = unsafe { WaitForSingleObject(proc_handle.raw(), 30_000) };
        let mut exit_code = 1u32;
        if unsafe { GetExitCodeProcess(proc_handle.raw(), &mut exit_code) } != 0 && exit_code != 0 {
            bail!("The elevated installer exited with status {exit_code}.");
        }
    }
    Ok(())
}

/// Non-blocking trigger used by Settings → Permissions (`Call::Allow { permission: "uac" }`).
pub(super) fn request_install_elevated() -> Result<()> {
    let exe = std::env::current_exe().context("could not find icebowd.exe")?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    verify_admin_only_executable_path(&exe)?;
    let sid = current_user_sid()?;
    if is_elevated() {
        let _ = install(Some(&exe), Some(&sid))?;
        return Ok(());
    }
    let args = vec![
        "screen-service".to_owned(),
        "install".to_owned(),
        "--host-exe".to_owned(),
        exe.to_string_lossy().into_owned(),
        "--user-sid".to_owned(),
        sid,
    ];
    run_elevated_self(&args, false)
}

fn wait_service_state(service: SC_HANDLE, wanted: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(service, &mut status) } != 0 && status.dwCurrentState == wanted {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn stop_existing_service(scm: SC_HANDLE) {
    let name_w = wide_null(SERVICE_NAME);
    let Some(service) =
        OwnedScHandle::new(unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_STOP | SERVICE_QUERY_STATUS) })
    else {
        return;
    };
    let mut status = SERVICE_STATUS::default();
    let _ = unsafe { ControlService(service.raw(), SERVICE_CONTROL_STOP, &mut status) };
    let _ = wait_service_state(service.raw(), SERVICE_STOPPED, Duration::from_secs(8));
}

pub(super) fn install(host_exe: Option<&Path>, user_sid: Option<&str>) -> Result<String> {
    let exe = match host_exe {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe().context("could not find icebowd.exe")?,
    };
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    verify_admin_only_executable_path(&exe)?;
    let sid = match user_sid {
        Some(sid) if is_valid_sid(sid) => sid.to_owned(),
        Some(bad) => bail!("invalid Windows user SID: {bad}"),
        None => current_user_sid()?,
    };
    if !is_elevated() {
        let args = vec![
            "screen-service".to_owned(),
            "install".to_owned(),
            "--host-exe".to_owned(),
            exe.to_string_lossy().into_owned(),
            "--user-sid".to_owned(),
            sid,
        ];
        run_elevated_self(&args, true)?;
        invalidate_cache();
        return Ok("Installed and started the Icebow Screen Service.".to_owned());
    }

    enable_privilege("SeTakeOwnershipPrivilege");
    enable_privilege("SeRestorePrivilege");

    let scm = OwnedScHandle::new(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) })
        .ok_or_else(|| anyhow!("OpenSCManagerW failed: {}", io::Error::last_os_error()))?;
    stop_existing_service(scm.raw());

    let program_data = program_data_base_dir();
    let parent_dir = service_parent_dir();
    let dir = service_install_dir();
    reject_reparse_point(&program_data)?;
    reject_reparse_point(&parent_dir)?;
    reject_reparse_point(&dir)?;

    let sd = SecurityDescriptor::from_sddl(service_binary_sddl())?;
    std::fs::create_dir_all(&parent_dir).with_context(|| format!("could not create {}", parent_dir.display()))?;
    reject_reparse_point(&parent_dir)?;
    sd.apply_owner_and_protected_dacl_to_file(&parent_dir)?;

    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    reject_reparse_point(&dir)?;
    sd.apply_owner_and_protected_dacl_to_file(&dir)?;

    let dst = service_binary_path();
    reject_reparse_point(&dst)?;
    let mut copied = Err(io::Error::other("not attempted"));
    for _ in 0..20 {
        copied = std::fs::copy(&exe, &dst);
        if copied.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    copied.with_context(|| format!("could not copy {} to {}", exe.display(), dst.display()))?;
    reject_reparse_point(&dst)?;
    sd.apply_owner_and_protected_dacl_to_file(&dst)?;

    write_registry_config(&exe, &sid)?;

    let name_w = wide_null(SERVICE_NAME);
    let display_w = wide_null(SERVICE_DISPLAY_NAME);
    let bin_cmd = format!("{} screen-service", quote_win_arg(&dst.to_string_lossy()));
    let bin_w = wide_null(&bin_cmd);

    let service = match OwnedScHandle::new(unsafe {
        CreateServiceW(
            scm.raw(),
            name_w.as_ptr(),
            display_w.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            bin_w.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
        )
    }) {
        Some(created) => created,
        None => {
            let err = unsafe { GetLastError() };
            if err != ERROR_SERVICE_EXISTS {
                bail!("CreateServiceW failed (error {err})");
            }
            let existing = OwnedScHandle::new(unsafe { OpenServiceW(scm.raw(), name_w.as_ptr(), SERVICE_ALL_ACCESS) })
                .ok_or_else(|| anyhow!("OpenServiceW failed: {}", io::Error::last_os_error()))?;
            if unsafe {
                ChangeServiceConfigW(
                    existing.raw(),
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    bin_w.as_ptr(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    display_w.as_ptr(),
                )
            } == 0
            {
                bail!("ChangeServiceConfigW failed: {}", io::Error::last_os_error());
            }
            existing
        }
    };

    if unsafe { StartServiceW(service.raw(), 0, null()) } == 0 {
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_ALREADY_RUNNING {
            bail!("StartServiceW failed (error {err})");
        }
    }
    if !wait_service_state(service.raw(), SERVICE_RUNNING, Duration::from_secs(10)) {
        bail!("Icebow Screen Service did not reach running state in time.");
    }
    invalidate_cache();
    Ok("Installed and started the Icebow Screen Service.".to_owned())
}

pub(super) fn uninstall() -> Result<String> {
    if !is_elevated() {
        run_elevated_self(&["screen-service".to_owned(), "uninstall".to_owned()], true)?;
        invalidate_cache();
        return Ok("Removed the Icebow Screen Service.".to_owned());
    }
    let scm = OwnedScHandle::new(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) })
        .ok_or_else(|| anyhow!("OpenSCManagerW failed: {}", io::Error::last_os_error()))?;
    let name_w = wide_null(SERVICE_NAME);
    if let Some(service) = OwnedScHandle::new(unsafe { OpenServiceW(scm.raw(), name_w.as_ptr(), SERVICE_ALL_ACCESS) }) {
        let mut status = SERVICE_STATUS::default();
        let _ = unsafe { ControlService(service.raw(), SERVICE_CONTROL_STOP, &mut status) };
        let _ = wait_service_state(service.raw(), SERVICE_STOPPED, Duration::from_secs(8));
        if unsafe { DeleteService(service.raw()) } == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_SERVICE_DOES_NOT_EXIST {
                bail!("DeleteService failed (error {err})");
            }
        }
    }
    delete_registry_config();
    let dir = service_install_dir();
    if dir.exists() {
        for _ in 0..10 {
            if std::fs::remove_dir_all(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    invalidate_cache();
    Ok("Removed the Icebow Screen Service.".to_owned())
}

pub(super) fn status() -> String {
    let installed_state = (|| -> Option<u32> {
        let scm = OwnedScHandle::new(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) })?;
        let name_w = wide_null(SERVICE_NAME);
        let svc = OwnedScHandle::new(unsafe { OpenServiceW(scm.raw(), name_w.as_ptr(), SERVICE_QUERY_STATUS) })?;
        let mut st = SERVICE_STATUS::default();
        (unsafe { QueryServiceStatus(svc.raw(), &mut st) } != 0).then_some(st.dwCurrentState)
    })();
    let ready = probe_now();
    match (installed_state, ready) {
        (Some(SERVICE_RUNNING), true) => {
            "Icebow Screen Service: running and ready (UAC, elevated windows, and lock screen enabled).".to_owned()
        }
        (Some(SERVICE_RUNNING), false) => {
            "Icebow Screen Service: running, but not authorized for this icebowd.exe path. Run `icebowd screen-service install` or click Allow in Settings \u{2192} Permissions.".to_owned()
        }
        (Some(_), _) => "Icebow Screen Service: installed but not running.".to_owned(),
        (None, _) => "Icebow Screen Service: not installed.".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Client side (used by `icebowd serve` and `icebowd permissions` in Session N)
// ---------------------------------------------------------------------------

fn invalidate_cache() {
    if let Ok(mut guard) = CLIENT_PIPE.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = AVAILABILITY_CACHE.lock() {
        *guard = None;
    }
}

pub(super) fn call(req: &HelperRequest) -> Result<HelperResponse> {
    let mut guard = CLIENT_PIPE.lock().map_err(|_| anyhow!("screen helper pipe lock poisoned"))?;
    for attempt in 0..2 {
        if guard.is_none() {
            match SyncPipe::connect(PUBLIC_PIPE_NAME, PIPE_WAIT_TIMEOUT_MS) {
                Ok(pipe) => *guard = Some(pipe),
                Err(why) => {
                    if let Ok(mut cache) = AVAILABILITY_CACHE.lock() {
                        *cache = Some((Instant::now(), false));
                    }
                    return Err(why);
                }
            }
        }
        let pipe = guard.as_mut().expect("pipe just connected");
        let exchange = write_frame(pipe, req).and_then(|()| read_frame::<_, HelperResponse>(pipe));
        match exchange {
            Ok(resp) => {
                if let Ok(mut cache) = AVAILABILITY_CACHE.lock() {
                    *cache = Some((Instant::now(), true));
                }
                return Ok(resp);
            }
            Err(why) => {
                *guard = None;
                if attempt == 1 {
                    if let Ok(mut cache) = AVAILABILITY_CACHE.lock() {
                        *cache = Some((Instant::now(), false));
                    }
                    return Err(why);
                }
            }
        }
    }
    bail!("screen helper request failed")
}

pub(super) fn probe_now() -> bool {
    let ok = matches!(
        call(&HelperRequest::Ping),
        Ok(HelperResponse::Pong { version, .. }) if version == PROTOCOL_VERSION
    );
    if let Ok(mut cache) = AVAILABILITY_CACHE.lock() {
        *cache = Some((Instant::now(), ok));
    }
    ok
}

pub(super) fn available() -> bool {
    let now = Instant::now();
    if let Ok(guard) = AVAILABILITY_CACHE.lock()
        && let Some((at, ready)) = *guard
        && now.saturating_duration_since(at) < AVAILABILITY_TTL
    {
        return ready;
    }
    probe_now()
}

// ---------------------------------------------------------------------------
// Session 0 LocalSystem Service (`icebowd screen-service`)
// ---------------------------------------------------------------------------

fn enable_privilege(name: &str) {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) } == 0 {
        return;
    }
    let Some(token) = OwnedHandle::new(token) else { return };
    let wide = wide_null(name);
    let mut luid = LUID::default();
    if unsafe { LookupPrivilegeValueW(null(), wide.as_ptr(), &mut luid) } == 0 {
        return;
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
    };
    let _ = unsafe { AdjustTokenPrivileges(token.raw(), 0, &privileges, 0, null_mut(), null_mut()) };
}

fn report_service_status(state: u32, controls: u32, exit_code: u32, wait_hint: u32) {
    let handle = SERVICE_STATUS_HANDLE_CELL.load(Ordering::Acquire);
    if handle.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    let _ = unsafe { SetServiceStatus(handle, &status) };
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report_service_status(SERVICE_STOP_PENDING, 0, 0, 5_000);
            let stop = SERVICE_STOP_EVENT.load(Ordering::Acquire);
            if !stop.is_null() {
                unsafe { SetEvent(stop) };
            }
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 0,
    }
}

struct ActiveWorker {
    session_id: u32,
    process: OwnedHandle,
    pipe: OverlappedPipe,
}

impl ActiveWorker {
    fn is_alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.process.raw(), 0) == WAIT_TIMEOUT }
    }
}

impl Drop for ActiveWorker {
    fn drop(&mut self) {
        if self.is_alive() {
            let _ = unsafe { TerminateProcess(self.process.raw(), 0) };
        }
    }
}

struct WorkerBridge {
    worker: Option<ActiveWorker>,
    stop_event: HANDLE,
}

unsafe impl Send for WorkerBridge {}

impl WorkerBridge {
    fn new(stop_event: HANDLE) -> Self {
        Self { worker: None, stop_event }
    }

    fn shutdown(&mut self) {
        self.worker = None;
    }

    fn dispatch(&mut self, session_id: u32, req: &HelperRequest) -> HelperResponse {
        for attempt in 0..2 {
            let needs_spawn = self.worker.as_ref().is_none_or(|w| w.session_id != session_id || !w.is_alive());
            if needs_spawn {
                self.worker = None;
                match spawn_session_worker(session_id, self.stop_event) {
                    Ok(worker) => self.worker = Some(worker),
                    Err(why) => {
                        return HelperResponse::Error(format!("could not start Windows screen worker: {why:#}"));
                    }
                }
            }
            let worker = self.worker.as_mut().expect("worker just spawned");
            let exchange =
                write_frame(&mut worker.pipe, req).and_then(|()| read_frame::<_, HelperResponse>(&mut worker.pipe));
            match exchange {
                Ok(resp) => return resp,
                Err(why) => {
                    self.worker = None;
                    if attempt == 1 {
                        return HelperResponse::Error(format!("Windows screen worker failed: {why:#}"));
                    }
                }
            }
        }
        HelperResponse::Error("Windows screen worker unavailable.".to_owned())
    }
}

fn random_hex_128() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn spawn_session_worker(session_id: u32, stop_event: HANDLE) -> Result<ActiveWorker> {
    let pipe_name = format!(r"\\.\pipe\icebow-screen-w-{session_id}-{}", random_hex_128());
    let pipe_w = wide_null(&pipe_name);
    let sd = SecurityDescriptor::from_sddl(worker_pipe_sddl())?;
    let sa = sd.as_security_attributes();
    let pipe_raw = unsafe {
        CreateNamedPipeW(
            pipe_w.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUF_SIZE,
            PIPE_BUF_SIZE,
            0,
            &sa,
        )
    };
    let pipe_handle = OwnedHandle::new(pipe_raw)
        .ok_or_else(|| anyhow!("CreateNamedPipeW(worker) failed: {}", io::Error::last_os_error()))?;

    let connect_event = create_manual_event()?;
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.hEvent = connect_event.raw();
    let connected_now = unsafe { ConnectNamedPipe(pipe_handle.raw(), &mut overlapped) } != 0;
    let pending = if !connected_now {
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_CONNECTED {
            false
        } else if err == ERROR_IO_PENDING {
            true
        } else {
            bail!("ConnectNamedPipe(worker) failed (error {err})");
        }
    } else {
        false
    };

    let mut own_token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own_token) } == 0 {
        bail!("OpenProcessToken(service) failed: {}", io::Error::last_os_error());
    }
    let own_token = OwnedHandle::new(own_token).ok_or_else(|| anyhow!("invalid service process token"))?;

    let mut dup_token: HANDLE = null_mut();
    if unsafe {
        DuplicateTokenEx(
            own_token.raw(),
            TOKEN_ALL_ACCESS,
            null(),
            SecurityIdentification,
            TokenPrimary,
            &mut dup_token,
        )
    } == 0
    {
        bail!("DuplicateTokenEx failed: {}", io::Error::last_os_error());
    }
    let dup_token = OwnedHandle::new(dup_token).ok_or_else(|| anyhow!("invalid duplicated token"))?;

    if unsafe {
        SetTokenInformation(dup_token.raw(), TokenSessionId, (&raw const session_id).cast(), size_of::<u32>() as u32)
    } == 0
    {
        bail!("SetTokenInformation(TokenSessionId={session_id}) failed: {}", io::Error::last_os_error());
    }
    let ui_access: u32 = 1;
    let _ = unsafe {
        SetTokenInformation(dup_token.raw(), TokenUIAccess, (&raw const ui_access).cast(), size_of::<u32>() as u32)
    };

    let exe = std::env::current_exe().context("service could not find its own executable")?;
    let exe_w = wide_path(&exe);
    let cmd_str = format!("{} screen-helper {}", quote_win_arg(&exe.to_string_lossy()), quote_win_arg(&pipe_name));
    let mut cmd_w = wide_null(&cmd_str);
    let mut desktop_w = wide_null(r"winsta0\default");

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    si.lpDesktop = desktop_w.as_mut_ptr();
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    if unsafe {
        CreateProcessAsUserW(
            dup_token.raw(),
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | NORMAL_PRIORITY_CLASS,
            null(),
            null(),
            &si,
            &mut pi,
        )
    } == 0
    {
        bail!("CreateProcessAsUserW(session={session_id}) failed: {}", io::Error::last_os_error());
    }
    let _thread = OwnedHandle::new(pi.hThread);
    let process = OwnedHandle::new(pi.hProcess).ok_or_else(|| anyhow!("worker process handle missing"))?;

    if pending {
        let handles = [connect_event.raw(), process.raw(), stop_event];
        let count = if stop_event.is_null() { 2 } else { 3 };
        let rc = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, WORKER_CONNECT_TIMEOUT_MS) };
        if rc != WAIT_OBJECT_0 {
            unsafe {
                CancelIoEx(pipe_handle.raw(), &overlapped);
                let mut ignored = 0u32;
                let _ = GetOverlappedResult(pipe_handle.raw(), &overlapped, &mut ignored, 1);
                TerminateProcess(process.raw(), 1);
            }
            bail!("screen worker in session {session_id} did not connect (wait rc {rc})");
        }
        let mut ignored = 0u32;
        if unsafe { GetOverlappedResult(pipe_handle.raw(), &overlapped, &mut ignored, 1) } == 0 {
            unsafe { TerminateProcess(process.raw(), 1) };
            bail!("GetOverlappedResult(worker connect) failed: {}", io::Error::last_os_error());
        }
    }

    let mut client_pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(pipe_handle.raw(), &mut client_pid) } == 0 || client_pid != pi.dwProcessId {
        unsafe { TerminateProcess(process.raw(), 1) };
        bail!("unexpected client connected to internal worker pipe");
    }

    let pipe = OverlappedPipe::new(pipe_handle, stop_event, WORKER_IO_TIMEOUT_MS, true)?;
    Ok(ActiveWorker { session_id, process, pipe })
}

struct VerifiedClient {
    pid: u32,
    session_id: u32,
}

fn verify_public_client(pipe: HANDLE, allowed_hosts: &[String], allowed_sid: Option<&str>) -> Result<VerifiedClient> {
    let mut client_pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut client_pid) } == 0 || client_pid == 0 {
        bail!("could not identify connecting process");
    }
    let Some(client_path) = query_process_image_path(client_pid) else {
        bail!("could not inspect connecting process image");
    };
    if !client_path_matches(&client_path, allowed_hosts) {
        bail!("unauthorized process image: {client_path}");
    }
    verify_admin_only_executable_path(Path::new(&client_path))?;

    let proc_handle = OwnedHandle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid) })
        .ok_or_else(|| anyhow!("could not open connecting process {client_pid}"))?;
    let mut raw_tok: HANDLE = null_mut();
    if unsafe { OpenProcessToken(proc_handle.raw(), TOKEN_QUERY, &mut raw_tok) } == 0 {
        bail!("could not open connecting process token");
    }
    let tok = OwnedHandle::new(raw_tok).ok_or_else(|| anyhow!("invalid connecting process token"))?;
    let integrity = token_integrity_rid(tok.raw())?;
    if integrity < SECURITY_MANDATORY_MEDIUM_RID_U32 {
        bail!("connecting process integrity level ({integrity:#x}) is below Medium");
    }
    let client_sid = token_user_sid(tok.raw())?;
    if let Some(expected_sid) = allowed_sid.filter(|s| is_valid_sid(s)) {
        if !client_sid.eq_ignore_ascii_case(expected_sid) && !is_privileged_windows_sid(&client_sid) {
            bail!("unauthorized connecting user SID: {client_sid}");
        }
    } else if !is_privileged_windows_sid(&client_sid) {
        bail!("no AllowedUserSid configured for non-administrative client {client_sid}");
    }

    let mut client_session = 0u32;
    if unsafe { ProcessIdToSessionId(client_pid, &mut client_session) } == 0 || client_session == 0 {
        bail!("connecting process is not in an interactive desktop session");
    }
    let active_console = unsafe { WTSGetActiveConsoleSessionId() };
    if active_console == u32::MAX || client_session != active_console {
        bail!("connecting session {client_session} is not the active console session ({active_console})");
    }
    Ok(VerifiedClient { pid: client_pid, session_id: client_session })
}

fn harden_and_bind_active_host(
    client_pid: u32,
    allowed_sid: Option<&str>,
    active_host: &Mutex<Option<(u32, OwnedHandle)>>,
) -> Result<()> {
    let mut guard = active_host.lock().map_err(|_| anyhow!("active host lock poisoned"))?;
    if let Some((bound_pid, ref bound_proc)) = *guard {
        if bound_pid == client_pid {
            return Ok(());
        }
        if unsafe { WaitForSingleObject(bound_proc.raw(), 0) == WAIT_TIMEOUT } {
            bail!("another Icebow host process (PID {bound_pid}) already owns the Windows Screen Service session");
        }
    }
    let sync_proc = OwnedHandle::new(unsafe { OpenProcess(SYNCHRONIZE, 0, client_pid) })
        .ok_or_else(|| anyhow!("could not open host process {client_pid} for lifecycle tracking"))?;
    if let Some(acl_proc) = OwnedHandle::new(unsafe { OpenProcess(WRITE_DAC | WRITE_OWNER, 0, client_pid) })
        && let Ok(sd) = SecurityDescriptor::from_sddl(&host_process_protection_sddl(allowed_sid))
    {
        let _ = sd.apply_to_kernel_object(acl_proc.raw());
    }
    *guard = Some((client_pid, sync_proc));
    Ok(())
}

fn handle_client_connection(
    mut pipe: OverlappedPipe,
    allowed_hosts: Arc<Vec<String>>,
    allowed_sid: Option<String>,
    active_host: Arc<Mutex<Option<(u32, OwnedHandle)>>>,
    bridge: Arc<Mutex<WorkerBridge>>,
    active_clients: Arc<AtomicUsize>,
) {
    struct Decrement(Arc<AtomicUsize>);
    impl Drop for Decrement {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let _guard = Decrement(active_clients);

    let verified = match verify_public_client(pipe.raw(), &allowed_hosts, allowed_sid.as_deref()) {
        Ok(client) => client,
        Err(why) => {
            let _ = write_frame(&mut pipe, &HelperResponse::Error(format!("{why:#}")));
            return;
        }
    };

    loop {
        let req = match read_frame::<_, HelperRequest>(&mut pipe) {
            Ok(req) => req,
            Err(_) => break,
        };
        if !matches!(req, HelperRequest::Ping)
            && let Err(why) = harden_and_bind_active_host(verified.pid, allowed_sid.as_deref(), &active_host)
        {
            if write_frame(&mut pipe, &HelperResponse::Error(format!("{why:#}"))).is_err() {
                break;
            }
            continue;
        }
        let active_console = unsafe { WTSGetActiveConsoleSessionId() };
        let resp = if active_console == u32::MAX || verified.session_id != active_console {
            HelperResponse::Error("Host session is no longer the active console session.".to_owned())
        } else if let Ok(mut guard) = bridge.lock() {
            guard.dispatch(verified.session_id, &req)
        } else {
            HelperResponse::Error("Icebow Screen Service worker bridge unavailable.".to_owned())
        };
        if write_frame(&mut pipe, &resp).is_err() {
            break;
        }
    }
}

fn create_public_pipe_instance(pipe_w: &[u16], sd: &SecurityDescriptor, first_instance: bool) -> Option<OwnedHandle> {
    let sa = sd.as_security_attributes();
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first_instance {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let raw = unsafe {
        CreateNamedPipeW(
            pipe_w.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUF_SIZE,
            PIPE_BUF_SIZE,
            0,
            &sa,
        )
    };
    OwnedHandle::new(raw)
}

fn serve_public_pipe(stop_event: HANDLE) {
    enable_privilege("SeTcbPrivilege");
    enable_privilege("SeAssignPrimaryTokenPrivilege");
    enable_privilege("SeIncreaseQuotaPrivilege");
    enable_privilege("SeTakeOwnershipPrivilege");
    enable_privilege("SeRestorePrivilege");
    enable_privilege("SeDebugPrivilege");

    let mut allowed = Vec::new();
    if let Some(host_path) = read_registry_sz(REG_ALLOWED_HOST) {
        allowed.push(host_path);
    }
    let allowed_hosts = Arc::new(allowed);
    let user_sid = read_registry_sz(REG_ALLOWED_SID);
    let sddl = public_pipe_sddl(user_sid.as_deref());
    let Ok(sd) = SecurityDescriptor::from_sddl(&sddl) else {
        return;
    };
    let pipe_w = wide_null(PUBLIC_PIPE_NAME);
    // Fail closed if `PUBLIC_PIPE_NAME` was pre-squatted by another local process before service startup.
    let Some(mut next_pipe) = create_public_pipe_instance(&pipe_w, &sd, true) else {
        return;
    };
    let bridge = Arc::new(Mutex::new(WorkerBridge::new(stop_event)));
    let active_host: Arc<Mutex<Option<(u32, OwnedHandle)>>> = Arc::new(Mutex::new(None));
    let active_clients = Arc::new(AtomicUsize::new(0));

    loop {
        if unsafe { WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0 } {
            break;
        }
        let pipe_handle = next_pipe;
        let Ok(connect_event) = create_manual_event() else {
            break;
        };
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = connect_event.raw();
        let connected_now = unsafe { ConnectNamedPipe(pipe_handle.raw(), &mut overlapped) } != 0;
        if !connected_now {
            let err = unsafe { GetLastError() };
            if err == ERROR_IO_PENDING {
                let handles = [stop_event, connect_event.raw()];
                let rc = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                if rc == WAIT_OBJECT_0 {
                    unsafe {
                        CancelIoEx(pipe_handle.raw(), &overlapped);
                        let mut ignored = 0u32;
                        let _ = GetOverlappedResult(pipe_handle.raw(), &overlapped, &mut ignored, 1);
                    }
                    break;
                }
                if rc != WAIT_OBJECT_0 + 1 {
                    unsafe {
                        CancelIoEx(pipe_handle.raw(), &overlapped);
                        let mut ignored = 0u32;
                        let _ = GetOverlappedResult(pipe_handle.raw(), &overlapped, &mut ignored, 1);
                    }
                    let Some(replacement) = create_public_pipe_instance(&pipe_w, &sd, false) else {
                        break;
                    };
                    next_pipe = replacement;
                    continue;
                }
                let mut ignored = 0u32;
                if unsafe { GetOverlappedResult(pipe_handle.raw(), &overlapped, &mut ignored, 1) } == 0 {
                    let Some(replacement) = create_public_pipe_instance(&pipe_w, &sd, false) else {
                        break;
                    };
                    next_pipe = replacement;
                    continue;
                }
            } else if err != ERROR_PIPE_CONNECTED {
                let Some(replacement) = create_public_pipe_instance(&pipe_w, &sd, false) else {
                    break;
                };
                next_pipe = replacement;
                continue;
            }
        }

        // Pre-create the next server pipe instance BEFORE handing off or disconnecting `pipe_handle`
        // so the instance count of `PUBLIC_PIPE_NAME` never drops to zero while the service runs.
        let Some(standby) = create_public_pipe_instance(&pipe_w, &sd, false) else {
            break;
        };
        next_pipe = standby;

        if active_clients.load(Ordering::Acquire) >= MAX_CONCURRENT_CLIENTS {
            unsafe { DisconnectNamedPipe(pipe_handle.raw()) };
            continue;
        }
        let Ok(pipe) = OverlappedPipe::new(pipe_handle, stop_event, INFINITE, true) else {
            continue;
        };
        active_clients.fetch_add(1, Ordering::AcqRel);
        let allowed_hosts = allowed_hosts.clone();
        let allowed_sid = user_sid.clone();
        let active_host = active_host.clone();
        let bridge = bridge.clone();
        let active_clients = active_clients.clone();
        let _ = std::thread::Builder::new().name("icebow-screen-client".into()).spawn(move || {
            handle_client_connection(pipe, allowed_hosts, allowed_sid, active_host, bridge, active_clients)
        });
    }

    if let Ok(mut guard) = bridge.lock() {
        guard.shutdown();
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name_w = wide_null(SERVICE_NAME);
    let status_handle = unsafe { RegisterServiceCtrlHandlerExW(name_w.as_ptr(), Some(service_ctrl_handler), null()) };
    if status_handle.is_null() {
        return;
    }
    SERVICE_STATUS_HANDLE_CELL.store(status_handle, Ordering::Release);
    report_service_status(SERVICE_START_PENDING, 0, 0, 5_000);

    let Ok(stop_event) = create_manual_event() else {
        report_service_status(SERVICE_STOPPED, 0, 1, 0);
        return;
    };
    SERVICE_STOP_EVENT.store(stop_event.raw(), Ordering::Release);
    report_service_status(SERVICE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN, 0, 0);

    serve_public_pipe(stop_event.raw());

    SERVICE_STOP_EVENT.store(null_mut(), Ordering::Release);
    report_service_status(SERVICE_STOPPED, 0, 0, 0);
}

pub(super) fn run_service() -> Result<()> {
    let mut name_w = wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: name_w.as_mut_ptr(), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: null_mut(), lpServiceProc: None },
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_ACCESS_DENIED {
            bail!("screen-service must be started by the Windows Service Control Manager.");
        }
        bail!("StartServiceCtrlDispatcherW failed (error {err}).");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Session N SYSTEM Worker (`icebowd screen-helper <worker-pipe>`)
// ---------------------------------------------------------------------------

/// Serves the service's requests on `pipe_name`, answering `Ping` itself and handing every other
/// request to `handle`.
pub(super) fn run_helper(pipe_name: &str, mut handle: impl FnMut(HelperRequest) -> HelperResponse) -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut pipe = SyncPipe::connect(pipe_name, WORKER_CONNECT_TIMEOUT_MS)?;
    let session = current_session_id();
    loop {
        let req = match read_frame::<_, HelperRequest>(&mut pipe) {
            Ok(req) => req,
            Err(_) => break,
        };
        let resp = match req {
            HelperRequest::Ping => HelperResponse::Pong { version: PROTOCOL_VERSION, session },
            other => handle(other),
        };
        if write_frame(&mut pipe, &resp).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_admin_only_executable_path_accepts_system32_and_rejects_user_writable_temp() {
        let system_root =
            std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let cmd_exe = system_root.join("System32").join("cmd.exe");
        if cmd_exe.is_file() {
            verify_admin_only_executable_path(&cmd_exe)
                .expect("TrustedInstaller/System-protected System32 binary must pass");
        }

        let tmp_dir = std::env::temp_dir().join(format!("icebow-screen-svc-acl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let user_exe = tmp_dir.join("icebowd.exe");
        std::fs::write(&user_exe, b"MZ").unwrap();
        let err = verify_admin_only_executable_path(&user_exe)
            .expect_err("user-owned/writable executable in %TEMP% must be rejected");
        assert!(
            format!("{err:#}").contains("Administrator-protected"),
            "unexpected error for user-writable binary: {err:#}"
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn first_pipe_instance_flag_rejects_pre_squatted_named_pipe() {
        let pipe_name = format!(r"\\.\pipe\icebow-screen-squat-test-{}-{}", std::process::id(), random_hex_128());
        let pipe_w = wide_null(&pipe_name);
        let sid = current_user_sid().unwrap();
        let sd = SecurityDescriptor::from_sddl(&public_pipe_sddl(Some(&sid))).unwrap();

        let first = create_public_pipe_instance(&pipe_w, &sd, true).expect("initial FIRST_PIPE_INSTANCE bind");
        assert!(
            create_public_pipe_instance(&pipe_w, &sd, true).is_none(),
            "second FIRST_PIPE_INSTANCE bind on pre-existing pipe must fail closed"
        );
        assert!(
            create_public_pipe_instance(&pipe_w, &sd, false).is_some(),
            "same-process standby pipe creation without FIRST_PIPE_INSTANCE must succeed"
        );
        drop(first);
    }
}
