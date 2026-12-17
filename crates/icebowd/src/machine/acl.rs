//! Who may open a file or directory of this computer's, by its Windows security descriptor.

use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
};

use anyhow::{Result, anyhow, bail};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SE_FILE_OBJECT, SetNamedSecurityInfoW},
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    },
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

/// Keeps programs which run at low integrity, as sandboxed plugins do, from reading or writing
/// anything in `dir`.
pub(crate) fn seal_private_dir(dir: &Path) -> Result<()> {
    apply_sddl_security(dir, "S:(ML;OICI;NRNW;;;ME)", false)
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
