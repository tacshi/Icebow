//! Worktree lifecycle hooks (`icebow.json` / `paseo.json`) and `.worktreeinclude` file copying.

use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::{git, out};

const SETUP_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2 * 60);
const POLL: Duration = Duration::from_millis(25);
const STDERR_TAIL: usize = 600;

#[derive(Debug, Default, Deserialize)]
struct ProjectConfig {
    #[serde(default)]
    worktree: WorktreeHooks,
}

#[derive(Debug, Default, Deserialize)]
struct WorktreeHooks {
    #[serde(default)]
    setup: Vec<String>,
    #[serde(default)]
    teardown: Vec<String>,
}

/// Clones or copies untracked/ignored entries matched by `.worktreeinclude` from `origin` into the
/// freshly created worktree `at`, without clobbering files already present in `at`.
///
/// Uses native OS Copy-on-Write where available (`clonefile(2)` for whole directories and files on
/// macOS APFS, `ioctl(FICLONE)` reflinks on Linux Btrfs/XFS/bcachefs, and
/// `FSCTL_DUPLICATE_EXTENTS_TO_FILE` block cloning on Windows ReFS / Dev Drive), falling back
/// transparently to regular file copies across volumes or on filesystems without CoW support.
/// Only reads `.worktreeinclude` from `origin` (never from `at`, which may hold an untrusted branch).
pub(super) fn copy_included(origin: &Path, at: &Path) -> Result<()> {
    let include = origin.join(".worktreeinclude");
    if !include.is_file() {
        return Ok(());
    }

    let listed = out(git(origin)
        .args(["ls-files", "--others", "--ignored", "--directory", "--no-empty-directory", "-z", "--exclude-from"])
        .arg(&include))
    .with_context(|| format!("could not read .worktreeinclude matches in {}", origin.display()))?;

    for entry in listed.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let Ok(rel_str) = std::str::from_utf8(entry) else { continue };
        let rel = Path::new(rel_str.trim_end_matches(['/', '\\']));
        if !is_safe_relative(rel) {
            continue;
        }
        clone_entry(&origin.join(rel), at, rel)?;
    }
    Ok(())
}

fn is_safe_relative(path: &Path) -> bool {
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(part) if !part.eq_ignore_ascii_case(".git") => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

/// Ensures every ancestor component of `rel` inside `at` exists as a real directory (never a
/// symlink or regular file), returning `Ok(false)` when an existing non-directory in `at` blocks
/// descending safely.
fn ensure_safe_parent(at: &Path, rel: &Path) -> Result<bool> {
    let Some(parent) = rel.parent() else { return Ok(true) };
    let mut cur = at.to_path_buf();
    for comp in parent.components() {
        let Component::Normal(part) = comp else { return Ok(false) };
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if !meta.file_type().is_dir() {
                    return Ok(false);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur).with_context(|| format!("could not make folder {}", cur.display()))?;
            }
            Err(err) => {
                return Err(err).with_context(|| format!("could not inspect folder {}", cur.display()));
            }
        }
    }
    Ok(true)
}

fn clone_entry(src: &Path, at: &Path, rel: &Path) -> Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(src) else { return Ok(()) };
    if !ensure_safe_parent(at, rel)? {
        return Ok(());
    }
    let dst = at.join(rel);
    let ft = meta.file_type();
    if ft.is_dir() {
        clone_dir(src, &dst, rel)
    } else if ft.is_file() {
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Ok(());
        }
        clone_or_copy_file(src, &dst, &meta).with_context(|| format!("could not copy {} into worktree", rel.display()))
    } else if ft.is_symlink() {
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Ok(());
        }
        clone_or_copy_symlink(src, &dst)
            .with_context(|| format!("could not copy symlink {} into worktree", rel.display()))
    } else {
        Ok(())
    }
}

fn clone_dir(src_root: &Path, dst_root: &Path, rel_root: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dst_root) {
        Ok(dst_meta) => {
            if !dst_meta.file_type().is_dir() {
                return Ok(());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(target_os = "macos")]
            if try_clonefile_macos(src_root, dst_root).is_ok() {
                return Ok(());
            }
            std::fs::create_dir(dst_root).with_context(|| format!("could not make folder {}", dst_root.display()))?;
        }
        Err(err) => {
            return Err(err).with_context(|| format!("could not inspect folder {}", dst_root.display()));
        }
    }

    let mut stack = vec![(src_root.to_path_buf(), dst_root.to_path_buf(), rel_root.to_path_buf())];
    while let Some((src_dir, dst_dir, rel_dir)) = stack.pop() {
        let entries = match std::fs::read_dir(&src_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err).with_context(|| format!("could not read folder {}", src_dir.display())),
        };
        for entry in entries {
            let entry = entry.with_context(|| format!("could not read entry in {}", src_dir.display()))?;
            let name = entry.file_name();
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let child_src = entry.path();
            let Ok(child_meta) = std::fs::symlink_metadata(&child_src) else { continue };
            let child_dst = dst_dir.join(&name);
            let child_rel = rel_dir.join(&name);
            let child_ft = child_meta.file_type();
            if child_ft.is_dir() {
                match std::fs::symlink_metadata(&child_dst) {
                    Ok(existing) if existing.file_type().is_dir() => {
                        stack.push((child_src, child_dst, child_rel));
                    }
                    Ok(_) => continue,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        #[cfg(target_os = "macos")]
                        if try_clonefile_macos(&child_src, &child_dst).is_ok() {
                            continue;
                        }
                        std::fs::create_dir(&child_dst)
                            .with_context(|| format!("could not make folder {}", child_dst.display()))?;
                        stack.push((child_src, child_dst, child_rel));
                    }
                    Err(err) => {
                        return Err(err).with_context(|| format!("could not inspect folder {}", child_dst.display()));
                    }
                }
            } else if child_ft.is_file() {
                if std::fs::symlink_metadata(&child_dst).is_ok() {
                    continue;
                }
                clone_or_copy_file(&child_src, &child_dst, &child_meta)
                    .with_context(|| format!("could not copy {} into worktree", child_rel.display()))?;
            } else if child_ft.is_symlink() {
                if std::fs::symlink_metadata(&child_dst).is_ok() {
                    continue;
                }
                clone_or_copy_symlink(&child_src, &child_dst)
                    .with_context(|| format!("could not copy symlink {} into worktree", child_rel.display()))?;
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn try_clonefile_macos(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    const CLONE_NOFOLLOW: u32 = 0x0001;
    let c_src = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let c_dst = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: `c_src` and `c_dst` are valid NUL-terminated C strings. `CLONE_NOFOLLOW` prevents
    // dereferencing symlinks at `src`, and `clonefile` fails with `EEXIST` instead of overwriting `dst`.
    let rc = unsafe { libc::clonefile(c_src.as_ptr(), c_dst.as_ptr(), CLONE_NOFOLLOW) };
    if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn clone_or_copy_file(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    match try_clonefile_macos(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => copy_regular_file_unix(src, dst, meta),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn clone_or_copy_file(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    copy_regular_file_unix(src, dst, meta)
}

#[cfg(unix)]
fn copy_regular_file_unix(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut src_file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(src) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ELOOP) => {
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    if !src_file.metadata()?.is_file() {
        return Ok(());
    }

    let mode = meta.permissions().mode() & 0o777;
    let mut dst_file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode | 0o200)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dst)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(err),
    };

    #[cfg(any(target_os = "linux", target_os = "android"))]
    let cloned = {
        use std::os::fd::AsRawFd;
        // SAFETY: `dst_file` and `src_file` are valid open regular file descriptors; `FICLONE`
        // performs an O(1) CoW block reflink on Btrfs/XFS/bcachefs/OCFS2 and leaves both files
        // untouched at offset 0 on filesystems that return `EOPNOTSUPP` / `EXDEV`.
        unsafe { libc::ioctl(dst_file.as_raw_fd(), libc::FICLONE, src_file.as_raw_fd()) == 0 }
    };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let cloned = false;

    let copied = if cloned { Ok(()) } else { std::io::copy(&mut src_file, &mut dst_file).map(drop) };
    if let Err(err) = copied {
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        return Err(err);
    }
    let _ = dst_file.set_permissions(std::fs::Permissions::from_mode(mode));
    Ok(())
}

#[cfg(windows)]
fn clone_or_copy_file(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    if try_clone_file_windows(src, dst, meta).is_ok() {
        return Ok(());
    }
    copy_regular_file_windows(src, dst, meta)
}

#[cfg(windows)]
fn try_clone_file_windows(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                DUPLICATE_EXTENTS_DATA, FSCTL_DUPLICATE_EXTENTS_TO_FILE, FSCTL_GET_INTEGRITY_INFORMATION,
                FSCTL_GET_INTEGRITY_INFORMATION_BUFFER, FSCTL_SET_SPARSE,
            },
        },
    };

    let src_file = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(src)?;
    let src_meta = src_file.metadata()?;
    if src_meta.file_type().is_symlink() || !src_meta.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file"));
    }

    let src_handle = src_file.as_raw_handle();
    let mut integrity = FSCTL_GET_INTEGRITY_INFORMATION_BUFFER::default();
    let mut returned = 0u32;
    // SAFETY: `src_handle` is a valid open file handle and `integrity` points to writable memory
    // of exact size `size_of::<FSCTL_GET_INTEGRITY_INFORMATION_BUFFER>()`. Fails fast on non-ReFS volumes.
    let ok = unsafe {
        DeviceIoControl(
            src_handle,
            FSCTL_GET_INTEGRITY_INFORMATION,
            std::ptr::null(),
            0,
            std::ptr::addr_of_mut!(integrity).cast(),
            u32::try_from(std::mem::size_of::<FSCTL_GET_INTEGRITY_INFORMATION_BUFFER>()).unwrap_or(0),
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let cluster = u64::from(integrity.ClusterSizeInBytes);
    if cluster == 0 || !cluster.is_power_of_two() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid ReFS cluster size"));
    }

    let dst_file = match std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(dst) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(err),
    };

    let result = (|| -> std::io::Result<()> {
        let src_len = src_meta.len();
        if src_len > 0 {
            let dst_handle = dst_file.as_raw_handle();
            let mut bytes = 0u32;
            // Mark sparse before extending EOF so `set_len(aligned)` does not pre-zero physical blocks.
            // SAFETY: `dst_handle` is a valid writable file handle; `FSCTL_SET_SPARSE` takes no buffers.
            let sparse_ok = unsafe {
                DeviceIoControl(
                    dst_handle,
                    FSCTL_SET_SPARSE,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut bytes,
                    std::ptr::null_mut(),
                )
            };
            if sparse_ok == 0 {
                return Err(std::io::Error::last_os_error());
            }

            let aligned_u64 = src_len
                .checked_add(cluster - 1)
                .map(|n| n & !(cluster - 1))
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "file size overflow"))?;
            let aligned = i64::try_from(aligned_u64)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "file size overflow"))?;
            let cluster_i64 = i64::try_from(cluster)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "cluster size overflow"))?;

            dst_file.set_len(aligned_u64)?;
            let max_chunk = (1i64 << 32) - cluster_i64;
            let mut offset = 0i64;
            while offset < aligned {
                let chunk = (aligned - offset).min(max_chunk);
                let dup = DUPLICATE_EXTENTS_DATA {
                    FileHandle: src_handle,
                    SourceFileOffset: offset,
                    TargetFileOffset: offset,
                    ByteCount: chunk,
                };
                // SAFETY: `dst_handle` and `src_handle` are valid handles on the same volume, and `dup`
                // is cluster-aligned and `< 4 GiB` per ReFS `FSCTL_DUPLICATE_EXTENTS_TO_FILE` contract.
                let dup_ok = unsafe {
                    DeviceIoControl(
                        dst_handle,
                        FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                        std::ptr::addr_of!(dup).cast(),
                        u32::try_from(std::mem::size_of::<DUPLICATE_EXTENTS_DATA>()).unwrap_or(0),
                        std::ptr::null_mut(),
                        0,
                        &mut bytes,
                        std::ptr::null_mut(),
                    )
                };
                if dup_ok == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                offset += chunk;
            }
            if aligned_u64 != src_len {
                dst_file.set_len(src_len)?;
            }
        }
        if meta.permissions().readonly() {
            let _ = dst_file.set_permissions(meta.permissions());
        }
        Ok(())
    })();

    if let Err(err) = result {
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

#[cfg(windows)]
fn copy_regular_file_windows(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

    let mut src_file = match std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(src)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let src_meta = src_file.metadata()?;
    if src_meta.file_type().is_symlink() || !src_meta.is_file() {
        return Ok(());
    }

    let mut dst_file = match std::fs::OpenOptions::new().write(true).create_new(true).open(dst) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(err),
    };
    if let Err(err) = std::io::copy(&mut src_file, &mut dst_file) {
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        return Err(err);
    }
    if meta.permissions().readonly() {
        let _ = dst_file.set_permissions(meta.permissions());
    }
    Ok(())
}

#[cfg(unix)]
fn clone_or_copy_symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    match try_clonefile_macos(src, dst) {
        Ok(()) => return Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(_) => {}
    }

    let target = match std::fs::read_link(src) {
        Ok(target) => target,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    match std::os::unix::fs::symlink(target, dst) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
fn clone_or_copy_symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};

    let meta = match std::fs::symlink_metadata(src) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let target = match std::fs::read_link(src) {
        Ok(target) => target,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let created =
        if meta.file_type().is_symlink_dir() { symlink_dir(&target, dst) } else { symlink_file(&target, dst) };
    match created {
        // 1314 = ERROR_PRIVILEGE_NOT_HELD when Windows Developer Mode is off.
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists || err.raw_os_error() == Some(1314) => Ok(()),
        Err(err) => Err(err),
    }
}

/// Loads worktree hooks only from the trusted source checkout `origin`, never from `at`,
/// so an untrusted branch, PR, or agent edit inside a worktree cannot inject shell commands.
fn load_hooks(origin: &Path) -> Result<Option<(PathBuf, WorktreeHooks)>> {
    let candidates = [origin.join("icebow.json"), origin.join("paseo.json")];
    let Some(path) = candidates.into_iter().find(|candidate| candidate.is_file()) else {
        return Ok(None);
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("could not read worktree config {}", path.display()))?;
    let parsed: ProjectConfig =
        serde_json::from_str(&text).with_context(|| format!("could not parse worktree config {}", path.display()))?;
    Ok(Some((path, parsed.worktree)))
}

/// Runs `worktree.setup` commands sequentially inside `at` after creation.
pub(super) fn run_setup(origin: &Path, at: &Path, branch: &str) -> Result<()> {
    let Some((_, hooks)) = load_hooks(origin)? else { return Ok(()) };
    run_all("setup", &hooks.setup, origin, at, branch, SETUP_TIMEOUT)
}

/// Runs `worktree.teardown` commands sequentially inside `at` before removal.
pub(super) fn run_teardown(origin: &Path, at: &Path, branch: &str) -> Result<()> {
    let Some((_, hooks)) = load_hooks(origin)? else { return Ok(()) };
    run_all("teardown", &hooks.teardown, origin, at, branch, TEARDOWN_TIMEOUT)
}

fn run_all(phase: &str, commands: &[String], origin: &Path, at: &Path, branch: &str, timeout: Duration) -> Result<()> {
    for cmd in commands {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            continue;
        }
        run_one(phase, trimmed, origin, at, branch, timeout)?;
    }
    Ok(())
}

fn run_one(phase: &str, script: &str, origin: &Path, at: &Path, branch: &str, timeout: Duration) -> Result<()> {
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new("sh");
        c.arg("-c").arg(script).process_group(0);
        c
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{script}\"")).creation_flags(0x0800_0000);
        c
    };

    command
        .current_dir(at)
        .env("ICEBOW_SOURCE_CHECKOUT_PATH", origin)
        .env("ICEBOW_WORKTREE_PATH", at)
        .env("ICEBOW_BRANCH_NAME", branch)
        .env("PASEO_SOURCE_CHECKOUT_PATH", origin)
        .env("PASEO_WORKTREE_PATH", at)
        .env("PASEO_BRANCH_NAME", branch)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().with_context(|| format!("could not start worktree {phase} hook `{script}`"))?;
    let tree = crate::machine::terminals::Tree::of(Some(child.id()));

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || read_limited(stdout_pipe));
    let stderr_reader = std::thread::spawn(move || read_limited(stderr_pipe));

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some(tree) = &tree {
                    tree.end_after_reap();
                }
                break status;
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    if let Some(tree) = &tree {
                        tree.end();
                    }
                    kill_hook_process(&mut child);
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    bail!("worktree {phase} hook `{script}` timed out after {}s", timeout.as_secs());
                }
                std::thread::sleep(POLL);
            }
            Err(why) => {
                if let Some(tree) = &tree {
                    tree.end();
                }
                kill_hook_process(&mut child);
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(why).with_context(|| format!("worktree {phase} hook `{script}` failed while waiting"));
            }
        }
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();

    if status.success() {
        return Ok(());
    }
    let detail = tail_text(if stderr.trim().is_empty() { &stdout } else { &stderr });
    if detail.is_empty() {
        bail!("worktree {phase} hook `{script}` exited with {status}");
    }
    bail!("worktree {phase} hook `{script}` exited with {status}: {detail}");
}

fn kill_hook_process(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pgid) = libc::pid_t::try_from(child.id())
        && pgid > 0
    {
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

fn read_limited<R: Read>(reader: Option<R>) -> String {
    let Some(mut reader) = reader else { return String::new() };
    let mut buf = Vec::new();
    let _ = (&mut reader).take(64 * 1024).read_to_end(&mut buf);
    let _ = std::io::copy(&mut reader, &mut std::io::sink());
    String::from_utf8_lossy(&buf).into_owned()
}

fn tail_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= STDERR_TAIL {
        return trimmed.to_owned();
    }
    let mut start = trimmed.len() - STDERR_TAIL;
    while !trimmed.is_char_boundary(start) {
        start += 1;
    }
    format!("...{}", &trimmed[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_printing_over_128_kib_succeeds_without_sigpipe_and_timeout_kills_process_group() {
        let tmp = std::env::temp_dir().join(format!("icebow-hooks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        #[cfg(unix)]
        {
            // Write > 128 KiB to stdout and stderr; previously closing the pipe at 64 KiB killed the child via SIGPIPE.
            run_one(
                "setup",
                "awk 'BEGIN { for (i = 0; i < 4000; i++) print \"0123456789abcdef0123456789abcdef0123456789\" }'",
                &tmp,
                &tmp,
                "feat/test",
                Duration::from_secs(10),
            )
            .expect("hook emitting > 128 KiB must not fail with SIGPIPE");

            // Spawn a background child holding stdout open and verify timeout kills the entire process group promptly.
            let started = Instant::now();
            let err = run_one("setup", "(sleep 30) & wait", &tmp, &tmp, "feat/test", Duration::from_millis(120))
                .expect_err("sleeping hook must time out");
            assert!(err.to_string().contains("timed out"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(5), "process-group kill should prevent pipe-drain hang");
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn copy_included_clones_directories_symlinks_and_isolates_in_place_writes_without_clobbering() {
        use std::io::{Seek, SeekFrom, Write};

        let tmp = std::env::temp_dir().join(format!("icebow-cow-include-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let origin = tmp.join("origin");
        let at = tmp.join("wt");
        let outside = tmp.join("outside");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::create_dir_all(&at).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let run = |args: &[&str]| {
            let done = git(&origin)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&["init", "--quiet"]);
        std::fs::write(origin.join(".gitignore"), ".env\nnode_modules/\nbuild/\nsecrets/\n").unwrap();
        std::fs::write(origin.join(".worktreeinclude"), ".env\nnode_modules/\nbuild/\nsecrets/*\n").unwrap();
        run(&["add", ".gitignore", ".worktreeinclude"]);
        run(&["commit", "--quiet", "-m", "init"]);

        // Ignored standalone file, nested directory tree (`node_modules/`), and mixed directory (`build/`).
        std::fs::write(origin.join(".env"), "TOKEN=original_value\n").unwrap();
        std::fs::create_dir_all(origin.join("node_modules/pkg/bin")).unwrap();
        std::fs::create_dir_all(origin.join("node_modules/.bin")).unwrap();
        let cli_src = origin.join("node_modules/pkg/bin/cli.js");
        std::fs::write(&cli_src, "#!/usr/bin/env node\nconsole.log('v1');\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            std::fs::set_permissions(&cli_src, std::fs::Permissions::from_mode(0o755)).unwrap();
            symlink("../pkg/bin/cli.js", origin.join("node_modules/.bin/cli")).unwrap();
        }

        std::fs::create_dir_all(origin.join("build/cache")).unwrap();
        std::fs::write(origin.join("build/config.json"), "from-origin").unwrap();
        std::fs::write(origin.join("build/cache/blob.bin"), vec![0xAB; 128 * 1024]).unwrap();

        std::fs::create_dir_all(origin.join("secrets")).unwrap();
        std::fs::write(origin.join("secrets/key.pem"), "private-key").unwrap();

        // Pre-populate `at` with a tracked file inside `build/` to verify directory merging never clobbers `at`.
        std::fs::create_dir_all(at.join("build")).unwrap();
        std::fs::write(at.join("build/config.json"), "tracked-in-worktree").unwrap();

        // Simulate an untrusted symlink directory inside `at` pointing outside the worktree.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, at.join("secrets")).unwrap();
        }

        copy_included(&origin, &at).unwrap();

        assert_eq!(std::fs::read_to_string(at.join(".env")).unwrap(), "TOKEN=original_value\n");
        assert_eq!(
            std::fs::read_to_string(at.join("node_modules/pkg/bin/cli.js")).unwrap(),
            "#!/usr/bin/env node\nconsole.log('v1');\n"
        );
        assert_eq!(
            std::fs::read_to_string(at.join("build/config.json")).unwrap(),
            "tracked-in-worktree",
            "existing files in target worktree must never be overwritten"
        );
        assert_eq!(std::fs::read(at.join("build/cache/blob.bin")).unwrap(), vec![0xAB; 128 * 1024]);
        assert!(!outside.join("key.pem").exists(), "symlink ancestor inside `at` must never be traversed");

        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let wt_cli_meta = std::fs::symlink_metadata(at.join("node_modules/pkg/bin/cli.js")).unwrap();
            let orig_cli_meta = std::fs::symlink_metadata(&cli_src).unwrap();
            assert_eq!(wt_cli_meta.permissions().mode() & 0o111, 0o111, "executable bit preserved");
            assert_ne!(wt_cli_meta.ino(), orig_cli_meta.ino(), "CoW clone must allocate distinct inodes, not hardlink");

            let bin_link = at.join("node_modules/.bin/cli");
            assert!(std::fs::symlink_metadata(&bin_link).unwrap().file_type().is_symlink());
            assert_eq!(std::fs::read_link(&bin_link).unwrap(), Path::new("../pkg/bin/cli.js"));
        }

        // Mutate cloned files IN PLACE (without unlinking) to prove Copy-on-Write isolation from `origin`.
        let mut wt_env = std::fs::OpenOptions::new().write(true).open(at.join(".env")).unwrap();
        wt_env.seek(SeekFrom::Start(0)).unwrap();
        wt_env.write_all(b"TOKEN=mutated_in_wt!\n").unwrap();
        drop(wt_env);

        let mut wt_blob = std::fs::OpenOptions::new().write(true).open(at.join("build/cache/blob.bin")).unwrap();
        wt_blob.seek(SeekFrom::Start(0)).unwrap();
        wt_blob.write_all(&[0xCD; 64]).unwrap();
        drop(wt_blob);

        assert_eq!(
            std::fs::read_to_string(origin.join(".env")).unwrap(),
            "TOKEN=original_value\n",
            "in-place mutation in worktree must never mutate origin"
        );
        assert_eq!(
            &std::fs::read(origin.join("build/cache/blob.bin")).unwrap()[..64],
            &[0xAB; 64],
            "in-place mutation of cloned directory payload must never mutate origin"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Verify Unix fallback copy path preserves read-only and executable modes and ignores symlinks.
            let ro_src = tmp.join("readonly.txt");
            std::fs::write(&ro_src, "frozen").unwrap();
            std::fs::set_permissions(&ro_src, std::fs::Permissions::from_mode(0o444)).unwrap();
            let ro_meta = std::fs::symlink_metadata(&ro_src).unwrap();
            let ro_dst = tmp.join("readonly-copy.txt");
            copy_regular_file_unix(&ro_src, &ro_dst, &ro_meta).unwrap();
            assert_eq!(std::fs::read_to_string(&ro_dst).unwrap(), "frozen");
            assert_eq!(std::fs::symlink_metadata(&ro_dst).unwrap().permissions().mode() & 0o777, 0o444);

            // Re-running on existing destination will not clobber it.
            std::fs::set_permissions(&ro_src, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::write(&ro_src, "changed").unwrap();
            copy_regular_file_unix(&ro_src, &ro_dst, &ro_meta).unwrap();
            assert_eq!(std::fs::read_to_string(&ro_dst).unwrap(), "frozen");
            std::fs::set_permissions(&ro_dst, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
