//! What is for this user alone: files that nobody else reads, the keys in some of them, and locks that
//! other programs of this user respect.

use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::HostId;
use iroh::{EndpointId, SecretKey};

/// Makes `folder` if it is not there yet, and keeps everyone else out of it.
pub(crate) fn make_folder(folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    keep_out(folder, true).with_context(|| format!("could not keep others out of {}", folder.display()))
}

/// Writes `path` whole or not at all, in a folder that it makes and keeps everyone else out of as well.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    if let Some(folder) = path.parent() {
        if !folder.exists() {
            std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        }
        let _ = keep_out(folder, true);
    }
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("file");
    let nth = NEXT.fetch_add(1, Ordering::Relaxed);
    let new = path.with_file_name(format!(".{name}.tmp.{}.{nth}", std::process::id()));
    write_new(&new, bytes).and_then(|()| put_in_place(&new, path)).map_err(|why| {
        let _ = std::fs::remove_file(&new);
        anyhow::Error::new(why).context(format!("could not write {}", path.display()))
    })
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut how = OpenOptions::new();
    how.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    let mut file = how.open(path)?;
    keep_out(path, false)?;
    file.write_all(bytes)
}

fn put_in_place(new: &Path, path: &Path) -> io::Result<()> {
    // Windows refuses for as long as someone else has the old one open, which is a moment.
    for _ in 0..9 {
        match std::fs::rename(new, path) {
            Err(why) if why.kind() == io::ErrorKind::PermissionDenied => std::thread::sleep(Duration::from_millis(20)),
            done => return done,
        }
    }
    std::fs::rename(new, path)
}

/// Takes from everyone but this user what they may do with `path`.
#[cfg(unix)]
fn keep_out(path: &Path, is_dir: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
    let own = mode & if is_dir { 0o700 } else { 0o600 };
    if mode == own { Ok(()) } else { std::fs::set_permissions(path, std::fs::Permissions::from_mode(own)) }
}

/// Takes from everyone but this user what they may do with `path`.
#[cfg(windows)]
fn keep_out(path: &Path, is_dir: bool) -> io::Result<()> {
    harden_windows_private(path, is_dir);
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn keep_out(_: &Path, _: bool) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn current_user_sid() -> Option<&'static str> {
    static SID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SID.get_or_init(|| {
        use std::ptr;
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

/// Applies a protected user-only DACL directly to `path` via `SetKernelObjectSecurity` in O(1).
///
/// Unlike `SetNamedSecurityInfoW`, this updates only `path`'s own security descriptor and never
/// recursively traverses child trees (such as `<ICEBOW_HOME>\worktrees`). Directories keep `OICI`
/// ACEs so newly created children still inherit the protected DACL.
#[cfg(windows)]
fn harden_windows_private(path: &Path, is_dir: bool) {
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

/// As [`keep_out`], for what is only read.
#[cfg(not(windows))]
fn keep_out_once(path: &Path, is_dir: bool) {
    let _ = keep_out(path, is_dir);
}

/// As [`keep_out`], and only the first time in a while: it is for what is only read, and often.
#[cfg(windows)]
fn keep_out_once(path: &Path, is_dir: bool) {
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

/// The key kept in `path`, which is made the first time it is asked for.
pub(crate) fn identity(path: &Path) -> Result<SecretKey> {
    if let Ok(kept) = std::fs::read_to_string(path) {
        // An earlier version, or another program, may have let others at it.
        if let Some(folder) = path.parent() {
            keep_out_once(folder, true);
        }
        keep_out_once(path, false);
        return SecretKey::from_str(kept.trim()).ok().with_context(|| format!("{} is not a key", path.display()));
    }
    let key = SecretKey::generate();
    write(path, hex(&key.to_bytes()).as_bytes())?;
    Ok(key)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A secret for whoever can read where it is kept.
pub(crate) fn secret() -> String {
    hex(&SecretKey::generate().to_bytes()[..16])
}

/// What the one that holds the key in `path` is called on the link.
pub(crate) fn id_of(path: &Path) -> Result<String> {
    Ok(name_of(identity(path)?.public()))
}

pub(crate) fn name_of(id: EndpointId) -> String {
    id.to_string()
}

pub fn valid_host(host: &HostId) -> bool {
    EndpointId::from_str(&host.0).is_ok()
}

/// Compares two byte slices in constant time with respect to their contents (returning `false`
/// immediately only when their lengths differ).
pub fn constant_time_eq(given: &[u8], kept: &[u8]) -> bool {
    if given.len() != kept.len() {
        return false;
    }
    let diff = given.iter().zip(kept).fold(0u8, |differs, (a, b)| differs | (a ^ b));
    std::hint::black_box(diff) == 0
}

/// A lock on a file, held until this is dropped.
pub(crate) struct Lock(File);

/// Unix keeps a lock for as long as any copy of its open file is around, and a program being started
/// has a copy of every open file until it runs. So closing the file is not enough to let go of it.
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Lock {
    /// `None` while someone else holds the lock on `path`, which is made if it is not there. It then says
    /// which process holds it, for a person who looks.
    pub(crate) fn take(path: &Path) -> Result<Option<Self>> {
        let taken = Self::open(path, true).with_context(|| format!("could not lock {}", path.display()))?;
        Ok(taken.inspect(|Self(file)| {
            let _ = file.set_len(0);
            let _ = writeln!(&*file, "{}", std::process::id());
        }))
    }

    /// Whether someone holds the lock on `path`, which is never made for this.
    pub(crate) fn is_held(path: &Path) -> bool {
        path.exists() && matches!(Self::open(path, false), Ok(None))
    }

    fn open(path: &Path, make: bool) -> io::Result<Option<Self>> {
        let mut how = OpenOptions::new();
        how.read(true).write(true).create(make).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
        // On Windows it is open to nobody else for as long as it is held.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut how, 0);
        let file = match how.open(path) {
            #[cfg(windows)]
            Err(why) if matches!(why.raw_os_error(), Some(32 | 33)) => return Ok(None),
            opened => opened?,
        };
        #[cfg(unix)]
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(why)) => return Err(why),
        }
        Ok(Some(Self(file)))
    }
}

/// An empty folder that is removed again when the test is over, also when it fails.
#[cfg(test)]
pub(crate) struct TestHome(std::path::PathBuf);

#[cfg(test)]
impl TestHome {
    /// `name` is to be short: a socket in a folder within may have little room for its path.
    pub(crate) fn new(name: &str) -> Self {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let nth = MADE.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("mf-{name}-{}-{nth}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }
}

#[cfg(test)]
impl std::ops::Deref for TestHome {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn what_is_private_is_closed_to_others_also_where_it_was_open_to_them() {
        use std::os::unix::fs::PermissionsExt;
        let home = TestHome::new("private");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let open = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let (folder, file) = (home.join("in"), home.join("in").join("key"));
        let key = identity(&file).unwrap();
        assert_eq!((mode(&folder), mode(&file)), (0o700, 0o600));

        open(&folder, 0o755);
        open(&file, 0o644);
        assert_eq!(identity(&file).unwrap().to_bytes(), key.to_bytes());
        assert_eq!((mode(&folder), mode(&file)), (0o700, 0o600));

        open(&folder, 0o755);
        open(&file, 0o644);
        write(&file, b"new").unwrap();
        assert_eq!((mode(&folder), mode(&file)), (0o700, 0o600));
        open(&folder, 0o755);
        make_folder(&folder).unwrap();
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing is left of the writing");
    }

    #[test]
    fn a_dropped_lock_is_free_at_once_even_while_a_starting_program_has_a_copy_of_its_file() {
        let home = TestHome::new("copied");
        let path = home.join("lock");
        assert!(!Lock::is_held(&path) && !path.exists());
        let lock = Lock::take(&path).unwrap().unwrap();
        assert!(Lock::is_held(&path) && Lock::take(&path).unwrap().is_none());
        #[cfg(unix)]
        let _copy = lock.0.try_clone().unwrap();
        drop(lock);
        assert!(!Lock::is_held(&path) && Lock::take(&path).unwrap().is_some());
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_hardening_protects_dir_and_files_without_recursing_into_subtrees() {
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
            assert_eq!(rc, ERROR_SUCCESS, "GetNamedSecurityInfoW failed on {}", path.display());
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
            assert!(!sddl_ptr.is_null());
            let mut len = 0usize;
            while unsafe { *sddl_ptr.add(len) } != 0 {
                len += 1;
            }
            let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sddl_ptr, len) });
            unsafe { LocalFree(sddl_ptr.cast()) };
            sddl
        }

        let dir = TestHome::new("acl");
        let nested = dir.join("worktrees").join("repo");
        std::fs::create_dir_all(&nested).unwrap();
        let existing_child = nested.join("existing.txt");
        std::fs::write(&existing_child, b"keep").unwrap();
        let before_child_sddl = dacl_sddl(&existing_child);

        let key_path = dir.join("host.key");
        let _ = identity(&key_path).unwrap();
        let _ = id_of(&key_path).unwrap();
        let data_path = dir.join("host.json");
        write(&data_path, b"{}").unwrap();

        let dir_sddl = dacl_sddl(&dir);
        let key_sddl = dacl_sddl(&key_path);
        let data_sddl = dacl_sddl(&data_path);
        assert!(dir_sddl.starts_with("D:P("), "dir DACL should be protected: {dir_sddl}");
        assert!(key_sddl.starts_with("D:P("), "key DACL should be protected: {key_sddl}");
        assert!(data_sddl.starts_with("D:P("), "private file DACL should be protected: {data_sddl}");
        assert_eq!(
            dacl_sddl(&existing_child),
            before_child_sddl,
            "hardening the parent folder must not recursively rewrite pre-existing subtree ACLs"
        );
    }
}
