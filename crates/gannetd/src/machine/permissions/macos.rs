use std::{
    ffi::{CStr, OsString, c_char, c_int, c_void},
    io::ErrorKind,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use gannet_proto::{Permission, Permissions};

const ACCESSIBILITY: &str = "accessibility";
const SCREEN: &str = "screen";
const FILES: &str = "files";

const LONGEST_PATH: usize = 4 * 1024;

const EVERY_IMAGE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX - 1);

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn CGRequestScreenCaptureAccess() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: isize,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_size: *mut usize,
        new: *mut c_void,
        new_size: usize,
    ) -> c_int;
}

pub(super) fn stand() -> Permissions {
    let program = responsible();
    let called = called(&program);
    let screen = screen_recording();
    let mut needed = vec![
        Permission {
            id: ACCESSIBILITY.to_owned(),
            name: "Accessibility".to_owned(),
            about: "Use the mouse and keyboard, and read what other apps show, as a person at this Mac does."
                .to_owned(),
            allowed: Some(unsafe { AXIsProcessTrusted() } != 0),
            how: format!("In System Settings, Privacy & Security, Accessibility, turn on {called}."),
            askable: true,
        },
        Permission {
            id: SCREEN.to_owned(),
            name: screen.to_owned(),
            about: "See the screen: take screenshots and recordings of it.".to_owned(),
            allowed: Some(unsafe { CGPreflightScreenCaptureAccess() } != 0),
            how: format!(
                "In System Settings, Privacy & Security, {screen}, turn on {called}. If macOS offers to quit and \
                 reopen it, choose Later: what an agent starts from then on sees the screen."
            ),
            askable: true,
        },
        Permission {
            id: FILES.to_owned(),
            name: "Full Disk Access".to_owned(),
            about: "Open every folder, Documents, Desktop and Downloads among them, without a command stopped until \
                    you say yes at this Mac."
                .to_owned(),
            allowed: opens_everything(),
            how: format!(
                "In System Settings, Privacy & Security, Full Disk Access, drag {called} into the list from the \
                 Finder window that asking opens, and turn it on."
            ),
            askable: true,
        },
    ];
    for permission in &mut needed {
        if permission.allowed == Some(true) {
            permission.how.clear();
        }
    }
    Permissions { program: called, needed }
}

pub(super) fn ask(id: &str) -> Result<()> {
    match id {
        ACCESSIBILITY => {
            ask_for_accessibility();
            open("Privacy_Accessibility")
        }
        SCREEN => {
            let _ = unsafe { CGRequestScreenCaptureAccess() };
            open("Privacy_ScreenCapture")
        }
        FILES => {
            open("Privacy_AllFiles")?;
            show_in_finder(&responsible())
        }
        _ => bail!("macOS has nothing called {id} for Gannet to ask for."),
    }
}

fn ask_for_accessibility() {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        if options.is_null() {
            return;
        }
        AXIsProcessTrustedWithOptions(options);
        CFRelease(options);
    }
}

fn open(anchor: &str) -> Result<()> {
    let address = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
    let opened = Command::new("/usr/bin/open").arg(&address).status().context("could not open System Settings")?;
    if !opened.success() {
        bail!("macOS would not open System Settings at {anchor}.")
    }
    Ok(())
}

fn show_in_finder(program: &Path) -> Result<()> {
    let shown = app_of(program).unwrap_or(program);
    let opened = Command::new("/usr/bin/open").arg("-R").arg(shown).status().context("could not open the Finder")?;
    if !opened.success() {
        bail!("The Finder would not show {}.", shown.display())
    }
    Ok(())
}

fn responsible() -> PathBuf {
    let own = std::process::id() as c_int;
    let pid = responsible_for(own).unwrap_or(own);
    path_of(pid).or_else(|| std::env::current_exe().ok()).unwrap_or_default()
}

fn responsible_for(pid: c_int) -> Option<c_int> {
    let found = unsafe { dlsym(EVERY_IMAGE, c"responsibility_get_pid_responsible_for_pid".as_ptr()) };
    if found.is_null() {
        return None;
    }
    let pid = unsafe {
        let responsible = std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int) -> c_int>(found);
        responsible(pid)
    };
    (pid > 0).then_some(pid)
}

fn path_of(pid: c_int) -> Option<PathBuf> {
    let mut buffer = vec![0u8; LONGEST_PATH];
    let written = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), LONGEST_PATH as u32) };
    let written = usize::try_from(written).ok().filter(|&written| written > 0)?;
    buffer.truncate(written);
    Some(PathBuf::from(OsString::from_vec(buffer)))
}

fn called(program: &Path) -> String {
    let own = std::env::current_exe().ok().is_some_and(|own| same(&own, program));
    let shown = if own { program } else { app_of(program).unwrap_or(program) };
    let name = if shown == program { shown.file_name() } else { shown.file_stem() };
    name.map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Gannet\u{2019}s host".to_owned())
}

fn same(one: &Path, other: &Path) -> bool {
    one == other || matches!((one.canonicalize(), other.canonicalize()), (Ok(one), Ok(other)) if one == other)
}

fn app_of(program: &Path) -> Option<&Path> {
    program.ancestors().find(|folder| folder.extension().is_some_and(|extension| extension == "app"))
}

fn opens_everything() -> Option<bool> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let guarded = ["Library/Application Support/com.apple.TCC/TCC.db", "Library/Safari/Bookmarks.plist"];
    for file in guarded {
        match std::fs::File::open(home.join(file)) {
            Ok(_) => return Some(true),
            Err(why) if why.kind() == ErrorKind::PermissionDenied => return Some(false),
            Err(_) => {}
        }
    }
    None
}

fn screen_recording() -> &'static str {
    if major_version().is_some_and(|major| major >= 15) {
        "Screen & System Audio Recording"
    } else {
        "Screen Recording"
    }
}

fn major_version() -> Option<u32> {
    let mut buffer = [0u8; 32];
    let mut size = buffer.len();
    let done = unsafe {
        sysctlbyname(c"kern.osproductversion".as_ptr(), buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0)
    };
    if done != 0 {
        return None;
    }
    let version = CStr::from_bytes_until_nul(&buffer[..size.min(buffer.len())]).ok()?.to_str().ok()?;
    version.split('.').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_called_by_its_app_unless_it_is_this_hosts_own() {
        let terminal = Path::new("/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal");
        assert_eq!(called(terminal), "Terminal");
        let code = Path::new("/Applications/Visual Studio Code.app/Contents/MacOS/Electron");
        assert_eq!(called(code), "Visual Studio Code");
        assert_eq!(called(Path::new("/opt/homebrew/bin/tmux")), "tmux");
        let own = std::env::current_exe().unwrap();
        assert_eq!(called(&own), own.file_name().unwrap().to_string_lossy());
    }

    #[test]
    fn each_is_asked_for_by_its_own_id_and_says_how_while_it_is_not_allowed() {
        let stand = stand();
        let ids: Vec<_> = stand.needed.iter().map(|permission| permission.id.as_str()).collect();
        assert_eq!(ids, [ACCESSIBILITY, SCREEN, FILES]);
        for permission in &stand.needed {
            assert_eq!(permission.how.is_empty(), permission.allowed == Some(true), "{permission:?}");
        }
        assert!(ask("camera").is_err());
    }
}
