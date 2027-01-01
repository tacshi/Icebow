//! Where the host keeps the Unix sockets that only the user's own programs may reach.

use std::{
    io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// The longest folder a socket is put in: a socket's whole path has to fit in 104 bytes on a Mac.
const LONGEST_BASE: usize = 56;

/// The folder for the sockets of `what`, a few letters, which only the user may look into.
pub(crate) fn socket_folder(what: &str) -> Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir() && dir.as_os_str().len() <= LONGEST_BASE)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = base.join(format!("icebow-{what}-{}", unsafe { libc::geteuid() }));
    make_private(&dir).with_context(|| format!("could not use {} for sockets", dir.display()))?;
    Ok(dir)
}

/// Makes `dir` unless it is there, and has only the user get into it. Anyone may have put something of
/// that name in a shared folder such as `/tmp` before, so one of another user or a link is refused.
fn make_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(why),
        _ => {}
    }
    let there = std::fs::symlink_metadata(dir)?;
    if !there.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, "it is not a folder"));
    }
    if there.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "it belongs to another user"));
    }
    if there.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_closed_to_others_and_never_reached_through_a_link() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("icebow-sockets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mode = |dir: &Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        let (mine, open, link) = (tmp.join("mine"), tmp.join("open"), tmp.join("link"));
        make_private(&mine).unwrap();
        assert_eq!(mode(&mine), 0o700);
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&open, &link).unwrap();
        assert_eq!(make_private(&link).unwrap_err().kind(), io::ErrorKind::NotADirectory);
        assert_eq!(mode(&open), 0o755);
        make_private(&open).unwrap();
        assert_eq!(mode(&open), 0o700);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
