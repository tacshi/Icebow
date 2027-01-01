//! Who may open what the host keeps on this computer.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::socket_folder;
#[cfg(windows)]
pub(crate) use windows::{apply_sddl_security, leave_only_inherited, seal_private_dir, strip_verbatim_prefix};
