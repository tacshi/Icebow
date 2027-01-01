//! Who may open a file or directory of this computer's, by its Windows security descriptor.

use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr,
};

use anyhow::{Result, anyhow, bail};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, LocalFree},
    Security::{
        ACE_HEADER, ACL, ACL_REVISION,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
            SE_FILE_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
        },
        DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetSecurityDescriptorSacl, GetTokenInformation, INHERITED_ACE, InitializeAcl, LABEL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetFinalPathNameByHandleW, READ_CONTROL, WRITE_DAC,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

const SDDL_REVISION_1: u32 = 1;

struct LocalAlloc(*mut std::ffi::c_void);

impl Drop for LocalAlloc {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn current_user_sid_string() -> Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    let mut token: HANDLE = ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        bail!("OpenProcessToken failed: {}", io::Error::last_os_error());
    }
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _guard = HandleGuard(token);

    let mut needed: u32 = 0;
    unsafe {
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        bail!("GetTokenInformation(TokenUser) size failed: {}", io::Error::last_os_error());
    }
    let mut buf = vec![0u8; needed as usize];
    if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
        bail!("GetTokenInformation(TokenUser) failed: {}", io::Error::last_os_error());
    }
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut wide_sid: *mut u16 = ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut wide_sid) } == 0 || wide_sid.is_null() {
        bail!("ConvertSidToStringSidW failed: {}", io::Error::last_os_error());
    }
    let _sid_guard = LocalAlloc(wide_sid.cast());
    let mut len = 0usize;
    while len < 256 && unsafe { *wide_sid.add(len) } != 0 {
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(wide_sid, len) };
    Ok(String::from_utf16_lossy(slice))
}

/// Keeps both other local Windows users and low-integrity sandboxed plugins from reading or
/// writing anything in `dir`, even when `ICEBOW_HOME` lives outside `%USERPROFILE%`.
pub(crate) fn seal_private_dir(dir: &Path) -> Result<()> {
    let user_sid = current_user_sid_string()?;
    let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})S:(ML;OICI;NRNW;;;ME)");
    apply_sddl_security(dir, &sddl, true)
}

pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(local) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(local);
    }
    path.to_path_buf()
}

/// Gives `path` the mandatory label in `sddl`, and its DACL, protected, with `apply_protected_dacl`.
pub(crate) fn apply_sddl_security(path: &Path, sddl: &str, apply_protected_dacl: bool) -> Result<()> {
    let clean = strip_verbatim_prefix(path);
    let mut wide_path = wide(clean.as_os_str());
    let wide_sddl = wide(OsStr::new(sddl));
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
    let _sd_guard = LocalAlloc(sd);

    let mut info_flags: u32 = 0;
    let mut sacl = ptr::null_mut();
    let mut sacl_present: i32 = 0;
    let mut sacl_defaulted: i32 = 0;
    let got_sacl = unsafe { GetSecurityDescriptorSacl(sd, &mut sacl_present, &mut sacl, &mut sacl_defaulted) };
    if got_sacl != 0 && sacl_present != 0 && !sacl.is_null() {
        info_flags |= LABEL_SECURITY_INFORMATION;
    } else {
        sacl = ptr::null_mut();
    }

    let mut dacl = ptr::null_mut();
    if apply_protected_dacl {
        let mut dacl_present: i32 = 0;
        let mut dacl_defaulted: i32 = 0;
        let got_dacl = unsafe { GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted) };
        if got_dacl == 0 || dacl_present == 0 || dacl.is_null() {
            bail!("GetSecurityDescriptorDacl failed for `{sddl}`");
        }
        info_flags |= DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    }

    if info_flags == 0 {
        bail!("security descriptor `{sddl}` contained neither SACL nor DACL");
    }

    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_mut_ptr(),
            SE_FILE_OBJECT,
            info_flags,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            sacl,
        )
    };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    Err(anyhow!(
        "SetNamedSecurityInfoW({sddl}) failed on {}: {}",
        clean.display(),
        std::io::Error::from_raw_os_error(rc as i32)
    ))
}

/// Has everything in `dir` let in whom `dir` itself lets in, and nobody else: a file may bring a
/// list of its own, as one moved in does, which stays when the folder's list changes. Goes on past
/// what it cannot change, and tells of the first such.
///
/// Links are left alone, and so is anything that turns out to lie elsewhere once it is open: a
/// program that can write in `dir` must not lead this out of it.
pub(crate) fn leave_only_inherited(dir: &Path) -> Result<()> {
    let base = lies_at(&open_for_list(dir)?)?;
    let (mut folders, mut failed) = (vec![dir.to_path_buf()], None);
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(why) => {
                failed.get_or_insert(anyhow!("{} could not be listed: {why}", folder.display()));
                continue;
            }
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if let Err(why) = drop_own_list(&path, &base)
                && why.kind() != io::ErrorKind::NotFound
            {
                failed.get_or_insert(anyhow!("{} keeps a list of its own: {why}", path.display()));
            }
            if kind.is_dir() {
                folders.push(path);
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Opens `path` itself, not what it links to, to read and change whom it lets in.
fn open_for_list(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Where an open file lies, whatever path led to it.
fn lies_at(file: &File) -> io::Result<PathBuf> {
    let mut said = vec![0u16; 1024];
    loop {
        let len = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), said.as_mut_ptr(), said.len() as u32, 0) }
            as usize;
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        if len < said.len() {
            return Ok(PathBuf::from(OsString::from_wide(&said[..len])));
        }
        said.resize(len + 1, 0);
    }
}

fn drop_own_list(path: &Path, base: &Path) -> io::Result<()> {
    let file = open_for_list(path)?;
    if !lies_at(&file)?.starts_with(base) || !has_own_list(&file)? {
        return Ok(());
    }
    let mut nobody = ACL::default();
    if unsafe { InitializeAcl(&mut nobody, std::mem::size_of::<ACL>() as u32, ACL_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // With nobody on a list of its own that is not protected, Windows fills in the folder's.
    let rc = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &nobody,
            ptr::null(),
        )
    };
    if rc == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(rc as i32)) }
}

/// Whether anyone is let in, or kept out, by the file itself rather than by the folder it is in.
fn has_own_list(file: &File) -> io::Result<bool> {
    let (mut dacl, mut sd): (*mut ACL, *mut std::ffi::c_void) = (ptr::null_mut(), ptr::null_mut());
    let rc = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let _sd_guard = LocalAlloc(sd);
    // No list at all lets everyone in.
    if dacl.is_null() {
        return Ok(true);
    }
    let (mut control, mut revision) = (0, 0);
    if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if control & SE_DACL_PROTECTED != 0 {
        return Ok(true);
    }
    for at in 0..u32::from(unsafe { (*dacl).AceCount }) {
        let mut ace = ptr::null_mut();
        if unsafe { GetAce(dacl, at, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if u32::from(unsafe { (*ace.cast::<ACE_HEADER>()).AceFlags }) & INHERITED_ACE == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}
