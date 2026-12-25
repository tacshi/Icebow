//! Icebow's host in the programs Windows starts as the person signs in, as launchd keeps it on a
//! Mac. The app's program is what is named there, not the host's: a console program would flash a
//! window at every sign-in.

use std::path::Path;

use windows_sys::Win32::{
    Foundation::ERROR_FILE_NOT_FOUND,
    System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "Icebow host";

/// Has Windows start the host at `program` at each sign-in, through the app beside it. Returns
/// whether it will: without an app there, nothing is named.
pub(super) fn keep(program: &Path) -> bool {
    let Some(command) = program.parent().map(|folder| folder.join("Icebow.exe")).filter(|app| app.is_file()) else {
        return false;
    };
    let value = wide(&command_line(&command));
    let bytes = u32::try_from(std::mem::size_of_val(value.as_slice())).unwrap_or(0);
    let (key, name) = (wide(RUN), wide(NAME));
    // SAFETY: each pointer is to a NUL-terminated UTF-16 string that outlives the call, and `bytes`
    // is the length of `value`.
    let kept = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), bytes)
    };
    kept == 0
}

pub(super) fn remove() {
    let (key, name) = (wide(RUN), wide(NAME));
    // SAFETY: both pointers are to NUL-terminated UTF-16 strings that outlive the call.
    let removed = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
    if removed != 0 && removed != ERROR_FILE_NOT_FOUND {
        eprintln!("icebowd: could not take Icebow's host out of the programs started at sign-in ({removed})");
    }
}

fn command_line(app: &Path) -> String {
    format!("\"{}\" --start-host", app.display())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_named_in_quotes_as_its_folder_may_have_spaces() {
        let app = Path::new(r"C:\Program Files\Icebow\Icebow.exe");
        assert_eq!(command_line(app), r#""C:\Program Files\Icebow\Icebow.exe" --start-host"#);
    }

    #[test]
    fn a_host_with_no_app_beside_it_is_not_started_at_sign_in() {
        assert!(!keep(Path::new(r"C:\nowhere at all\icebowd.exe")));
    }
}
