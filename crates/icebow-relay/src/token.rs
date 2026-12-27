use std::path::Path;

use anyhow::{Context, Result, bail};
use hmac::{Hmac, Mac};
use iroh_relay::server::{Access, AccessControl, ClientRequest};
use sha2::{Digest, Sha256};

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = Sha256::digest(a);
    let hb = Sha256::digest(b);
    ha.iter().zip(hb.iter()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn invite_tag(secret: &str, bucket: u64) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(format!("icebow-relay-invite:{bucket}").as_bytes());
    let full = mac.finalize().into_bytes();
    Some(full[..16].iter().map(|b| format!("{b:02x}")).collect())
}

fn device_tag(secret: &str, device: &str) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(format!("icebow-relay-device:{device}").as_bytes());
    let full = mac.finalize().into_bytes();
    Some(full[..16].iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(windows)]
fn current_user_sid() -> Option<&'static str> {
    use std::{ptr, sync::OnceLock};
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(|| {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, HANDLE, LocalFree},
            Security::{
                Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
            },
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        };

        let mut token: HANDLE = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            unsafe { CloseHandle(token) };
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) };
        unsafe { CloseHandle(token) };
        if ok == 0 {
            return None;
        }
        let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
        let mut wide_sid: *mut u16 = ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut wide_sid) } == 0 || wide_sid.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 256 && unsafe { *wide_sid.add(len) } != 0 {
            len += 1;
        }
        let user_sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide_sid, len) });
        unsafe { LocalFree(wide_sid.cast()) };
        Some(user_sid)
    })
    .as_deref()
}

/// Applies a protected user-only DACL directly to `path` via `SetKernelObjectSecurity` in O(1),
/// avoiding `SetNamedSecurityInfoW`'s recursive directory traversal.
#[cfg(windows)]
pub(crate) fn harden_windows_private(path: &Path, is_dir: bool) {
    use std::{
        ffi::OsStr,
        fs::OpenOptions,
        os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, DACL_SECURITY_INFORMATION,
            SetKernelObjectSecurity,
        },
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, WRITE_DAC,
        },
    };

    let Some(user_sid) = current_user_sid() else {
        return;
    };
    let sddl = if is_dir {
        format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})")
    } else {
        format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{user_sid})")
    };
    let wide_sddl: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(std::iter::once(0)).collect();
    let mut sd: *mut std::ffi::c_void = ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(wide_sddl.as_ptr(), 1, &mut sd, ptr::null_mut()) }
        == 0
        || sd.is_null()
    {
        return;
    }
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if is_dir {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    if let Ok(file) = OpenOptions::new()
        .access_mode(WRITE_DAC)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(flags)
        .open(path)
    {
        unsafe {
            SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION, sd);
        }
    }
    unsafe { LocalFree(sd) };
}

#[cfg(windows)]
fn harden_windows_private_once(path: &Path, is_dir: bool) {
    use std::{
        collections::HashSet,
        path::PathBuf,
        sync::{Mutex, OnceLock},
    };

    static HARDENED: OnceLock<Mutex<HashSet<(PathBuf, bool)>>> = OnceLock::new();
    let seen = HARDENED.get_or_init(|| Mutex::new(HashSet::new()));
    let key = (path.to_path_buf(), is_dir);
    if let Ok(guard) = seen.lock()
        && guard.contains(&key)
    {
        return;
    }
    harden_windows_private(path, is_dir);
    if let Ok(mut guard) = seen.lock() {
        if guard.len() >= 512 {
            guard.clear();
        }
        guard.insert(key);
    }
}

pub(crate) fn resolved(home: &Path) -> Result<String> {
    let env_token = std::env::var("ICEBOW_RELAY_TOKEN").ok();
    kept_or_env(home, env_token.as_deref())
}

fn validate_token(token: &str, source: &str) -> Result<()> {
    if token.is_empty() {
        bail!("{source} cannot be empty");
    }
    if token.starts_with("invite_") || token.starts_with("dev_") {
        bail!("{source} cannot start with `invite_` or `dev_`");
    }
    if !token.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'@' | b'/' | b':' | b'?' | b'#' | b'%')) {
        bail!(
            "{source} must contain only ASCII graphic characters without `@`, `/`, `:`, `?`, `#`, `%`, or whitespace"
        );
    }
    Ok(())
}

pub(crate) fn kept_or_env(home: &Path, env_token: Option<&str>) -> Result<String> {
    if let Some(raw) = env_token {
        let token = raw.trim();
        if !token.is_empty() {
            validate_token(token, "ICEBOW_RELAY_TOKEN")?;
            return Ok(token.to_owned());
        }
    }
    kept(home)
}

pub(crate) fn kept(home: &Path) -> Result<String> {
    let path = home.join("token");
    if let Ok(kept) = std::fs::read_to_string(&path) {
        let kept = kept.trim();
        if !kept.is_empty() {
            validate_token(kept, &format!("relay token in {}", path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = std::fs::metadata(home) {
                    let _ = std::fs::set_permissions(
                        home,
                        std::fs::Permissions::from_mode(meta.permissions().mode() & 0o700),
                    );
                }
                if let Ok(meta) = std::fs::metadata(&path) {
                    let _ = std::fs::set_permissions(
                        &path,
                        std::fs::Permissions::from_mode(meta.permissions().mode() & 0o600),
                    );
                }
            }
            #[cfg(windows)]
            {
                harden_windows_private_once(home, true);
                harden_windows_private_once(&path, false);
            }
            return Ok(kept.to_owned());
        }
    }
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the relay could not make a token: {why}"))?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let _ = std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("could not write {}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        file.write_all(token.as_bytes()).with_context(|| format!("could not write {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        harden_windows_private(home, true);
        std::fs::write(&path, &token).with_context(|| format!("could not write {}", path.display()))?;
        #[cfg(windows)]
        harden_windows_private(&path, false);
    }
    Ok(token)
}

pub(crate) struct Asked {
    token: String,
    revoked_path: Option<std::path::PathBuf>,
}

impl Asked {
    #[cfg(test)]
    pub(crate) fn of(token: String) -> Self {
        Self { token, revoked_path: None }
    }

    pub(crate) fn in_home(token: String, home: &Path) -> Self {
        Self { token, revoked_path: Some(home.join("revoked")) }
    }

    fn is(&self, brought: &str) -> bool {
        if ct_eq(self.token.as_bytes(), brought.as_bytes()) {
            return true;
        }
        let now_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.is_valid_invite(brought, now_secs) || self.is_valid_device(brought)
    }

    fn is_revoked(&self, device: &str) -> bool {
        let Some(path) = &self.revoked_path else { return false };
        let Ok(raw) = std::fs::read_to_string(path) else { return false };
        raw.lines().map(str::trim).any(|line| !line.is_empty() && !line.starts_with('#') && line == device)
    }

    fn is_valid_device(&self, brought: &str) -> bool {
        let Some(rest) = brought.strip_prefix("dev_") else { return false };
        let Some((device, given_tag)) = rest.rsplit_once('_') else { return false };
        if device.is_empty() || !device.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) {
            return false;
        }
        if self.is_revoked(device) {
            return false;
        }
        let Some(expected) = device_tag(&self.token, device) else { return false };
        ct_eq(expected.as_bytes(), given_tag.as_bytes())
    }

    fn is_valid_invite(&self, brought: &str, now_secs: u64) -> bool {
        let Some(rest) = brought.strip_prefix("invite_") else { return false };
        let Some((bucket_str, given_tag)) = rest.split_once('_') else { return false };
        let Ok(bucket) = bucket_str.parse::<u64>() else { return false };
        let now_bucket = now_secs / 300;
        if now_bucket.abs_diff(bucket) > 1 {
            return false;
        }
        let Some(expected) = invite_tag(&self.token, bucket) else { return false };
        ct_eq(expected.as_bytes(), given_tag.as_bytes())
    }
}

impl std::fmt::Debug for Asked {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("a relay's token")
    }
}

impl AccessControl for Asked {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        match request.auth_token() {
            Some(brought) if self.is(&brought) => Access::Allow,
            _ => Access::Deny { reason: Some("This relay serves only who brings its token.".to_owned()) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_makes_its_token_once_and_keeps_it() {
        let home = std::env::temp_dir().join(format!("mf-relay-token-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let made = kept(&home).unwrap();
        assert_eq!(made.len(), 32);
        assert!(made.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(kept(&home).unwrap(), made);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(home.join("token")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(home.join("token")).unwrap();
        assert_ne!(kept(&home).unwrap(), made);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn only_the_token_itself_is_the_token() {
        let asked = Asked::of("00112233445566778899aabbccddeeff".to_owned());
        assert!(asked.is("00112233445566778899aabbccddeeff"));
        assert!(!asked.is("00112233445566778899aabbccddeefe"));
        assert!(!asked.is("00112233445566778899aabbccddee"));
        assert!(!asked.is(""));
        assert_eq!(format!("{asked:?}"), "a relay's token");

        let tag_b10 = invite_tag("00112233445566778899aabbccddeeff", 10).unwrap();
        let invite = format!("invite_10_{tag_b10}");
        assert!(asked.is_valid_invite(&invite, 10 * 300));
        assert!(asked.is_valid_invite(&invite, 11 * 300 + 50));
        assert!(!asked.is_valid_invite(&invite, 12 * 300), "expired invite bucket must be rejected");
        assert!(!asked.is_valid_invite("invite_10_00000000000000000000000000000000", 10 * 300));

        let dev_home = std::env::temp_dir().join(format!("mf-relay-revoked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dev_home);
        std::fs::create_dir_all(&dev_home).unwrap();
        let asked_home = Asked::in_home("00112233445566778899aabbccddeeff".to_owned(), &dev_home);
        let dtag = device_tag("00112233445566778899aabbccddeeff", "phone-1").unwrap();
        let dtok = format!("dev_phone-1_{dtag}");
        assert!(asked_home.is(&dtok));
        assert!(!asked_home.is("dev_phone-2_00000000000000000000000000000000"));
        std::fs::write(dev_home.join("revoked"), "phone-1\n").unwrap();
        assert!(!asked_home.is(&dtok), "revoked device token must be rejected");
        let _ = std::fs::remove_dir_all(&dev_home);
    }

    #[test]
    fn env_token_overrides_disk_and_rejects_invalid_values() {
        let home = std::env::temp_dir().join(format!("mf-relay-env-token-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(kept_or_env(&home, Some("  my-fixed-token-123  ")).unwrap(), "my-fixed-token-123");
        assert!(!home.join("token").exists(), "env token should not need to write to disk");

        assert!(kept_or_env(&home, Some("bad@token")).is_err());
        assert!(kept_or_env(&home, Some("bad/token")).is_err());
        assert!(kept_or_env(&home, Some("bad:token")).is_err());
        assert!(kept_or_env(&home, Some("bad?token")).is_err());
        assert!(kept_or_env(&home, Some("bad#token")).is_err());
        assert!(kept_or_env(&home, Some("bad%20token")).is_err());
        assert!(kept_or_env(&home, Some("bad token")).is_err());
        assert!(kept_or_env(&home, Some("invite_10_abcd")).is_err());

        let fallback = kept_or_env(&home, Some("   ")).unwrap();
        assert_eq!(fallback.len(), 32);

        // Disk tokens must obey the exact same character and prefix validation rules.
        for bad in ["invite_99_deadbeef", "user:pass", "bad@disk", "bad/disk", "bad?disk", "bad#disk", "bad%25", "a b"]
        {
            std::fs::write(home.join("token"), bad).unwrap();
            assert!(kept(&home).is_err(), "disk token `{bad}` must be rejected");
        }
        std::fs::write(home.join("token"), "mounted-secret_token.1\n").unwrap();
        assert_eq!(kept(&home).unwrap(), "mounted-secret_token.1");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_hardening_protects_token_without_recursing_into_subtrees() {
        use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};
        use windows_sys::Win32::{
            Foundation::{ERROR_SUCCESS, LocalFree},
            Security::{
                Authorization::{
                    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
                },
                DACL_SECURITY_INFORMATION,
            },
        };

        fn dacl_sddl(path: &Path) -> String {
            let wide: Vec<u16> = OsStr::new(path.as_os_str()).encode_wide().chain(std::iter::once(0)).collect();
            let mut sd: *mut std::ffi::c_void = ptr::null_mut();
            let rc = unsafe {
                GetNamedSecurityInfoW(
                    wide.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut sd,
                )
            };
            assert_eq!(rc, ERROR_SUCCESS);
            let mut sddl_ptr: *mut u16 = ptr::null_mut();
            let ok = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    1,
                    DACL_SECURITY_INFORMATION,
                    &mut sddl_ptr,
                    ptr::null_mut(),
                )
            };
            unsafe { LocalFree(sd) };
            assert_ne!(ok, 0);
            let mut len = 0usize;
            while unsafe { *sddl_ptr.add(len) } != 0 {
                len += 1;
            }
            let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sddl_ptr, len) });
            unsafe { LocalFree(sddl_ptr.cast()) };
            sddl
        }

        let home = std::env::temp_dir().join(format!("icebow-relay-acl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let nested = home.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let existing = nested.join("keep.txt");
        std::fs::write(&existing, b"keep").unwrap();
        let before_sddl = dacl_sddl(&existing);

        let tok = kept(&home).unwrap();
        assert_eq!(kept(&home).unwrap(), tok);
        assert!(dacl_sddl(&home).starts_with("D:P("));
        assert!(dacl_sddl(&home.join("token")).starts_with("D:P("));
        assert_eq!(dacl_sddl(&existing), before_sddl);
        let _ = std::fs::remove_dir_all(&home);
    }
}
