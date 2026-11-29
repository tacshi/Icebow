//! What macOS asks a person to allow (System Settings, Privacy & Security) before a program uses
//! the computer as they do, as Tern's host checks it and asks for it.
//!
//! Accessibility and Screen Recording each have the system's own question, which also puts the
//! program in their list in System Settings. Full Disk Access has none: the program is added to
//! its list by hand, so the host shows it in the Finder to be dragged there.

use std::{
    ffi::{CStr, OsString, c_char, c_int, c_void},
    io::ErrorKind,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use tern_proto::{Permission, Permissions};

const ACCESSIBILITY: &str = "accessibility";
const SCREEN: &str = "screen";
const FILES: &str = "files";

/// The longest path `proc_pidpath` gives (`PROC_PIDPATHINFO_MAXSIZE`).
const LONGEST_PATH: usize = 4 * 1024;

/// `dlsym`'s handle for every image loaded in this process (`RTLD_DEFAULT`, -2).
const EVERY_IMAGE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX - 1);

/// A type of macOS's own that is only ever pointed at.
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
            // SAFETY: it takes nothing, and only asks the system.
            allowed: Some(unsafe { AXIsProcessTrusted() } != 0),
            how: format!("In System Settings, Privacy & Security, Accessibility, turn on {called}."),
            askable: true,
        },
        Permission {
            id: SCREEN.to_owned(),
            name: screen.to_owned(),
            about: "See the screen: take screenshots and recordings of it.".to_owned(),
            // SAFETY: as above.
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
            // SAFETY: it takes nothing. The system asks the person, once, and puts the program
            // in the list either way.
            let _ = unsafe { CGRequestScreenCaptureAccess() };
            open("Privacy_ScreenCapture")
        }
        FILES => {
            open("Privacy_AllFiles")?;
            show_in_finder(&responsible())
        }
        _ => bail!("macOS has nothing called {id} for Tern to ask for."),
    }
}

/// The system's own question for Accessibility, which also puts the program in its list.
fn ask_for_accessibility() {
    // SAFETY: the keys and values are the system's own constants, which the dictionary retains
    // with the callbacks it is given, and it is released once asked.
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

/// Opens System Settings at one list of Privacy & Security, by its anchor.
fn open(anchor: &str) -> Result<()> {
    let address = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
    let opened = Command::new("/usr/bin/open").arg(&address).status().context("could not open System Settings")?;
    if !opened.success() {
        bail!("macOS would not open System Settings at {anchor}.")
    }
    Ok(())
}

/// Shows `program` in the Finder, selected, to be dragged into a list: an app's own program
/// as its app.
fn show_in_finder(program: &Path) -> Result<()> {
    let shown = app_of(program).unwrap_or(program);
    let opened = Command::new("/usr/bin/open").arg("-R").arg(shown).status().context("could not open the Finder")?;
    if !opened.success() {
        bail!("The Finder would not show {}.", shown.display())
    }
    Ok(())
}

/// The program macOS asks about for this process: the one responsible for it. That is this
/// host where launchd started it, else the app or terminal that did.
fn responsible() -> PathBuf {
    let own = std::process::id() as c_int;
    let pid = responsible_for(own).unwrap_or(own);
    path_of(pid).or_else(|| std::env::current_exe().ok()).unwrap_or_default()
}

/// Which process macOS holds responsible for `pid`. The call is macOS's own and not published,
/// so it is looked up: a system without it says nothing.
fn responsible_for(pid: c_int) -> Option<c_int> {
    // SAFETY: the name is a C string, and the handle is the one for every loaded image.
    let found = unsafe { dlsym(EVERY_IMAGE, c"responsibility_get_pid_responsible_for_pid".as_ptr()) };
    if found.is_null() {
        return None;
    }
    // SAFETY: that is its signature, `pid_t (pid_t)`, and it only looks.
    let pid = unsafe {
        let responsible = std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int) -> c_int>(found);
        responsible(pid)
    };
    (pid > 0).then_some(pid)
}

/// Where the program a process runs is.
fn path_of(pid: c_int) -> Option<PathBuf> {
    let mut buffer = vec![0u8; LONGEST_PATH];
    // SAFETY: the buffer is as long as it is said to be.
    let written = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), LONGEST_PATH as u32) };
    let written = usize::try_from(written).ok().filter(|&written| written > 0)?;
    buffer.truncate(written);
    Some(PathBuf::from(OsString::from_vec(buffer)))
}

/// What System Settings lists `program` as: this host by its program's name, and an app that
/// started it, a terminal say, by the app's.
fn called(program: &Path) -> String {
    let own = std::env::current_exe().ok().is_some_and(|own| same(&own, program));
    let shown = if own { program } else { app_of(program).unwrap_or(program) };
    let name = if shown == program { shown.file_name() } else { shown.file_stem() };
    name.map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Tern\u{2019}s host".to_owned())
}

/// Whether two paths lead to the same file, however each is written.
fn same(one: &Path, other: &Path) -> bool {
    one == other || matches!((one.canonicalize(), other.canonicalize()), (Ok(one), Ok(other)) if one == other)
}

/// The app whose bundle `program` is in, if it is in one.
fn app_of(program: &Path) -> Option<&Path> {
    program.ancestors().find(|folder| folder.extension().is_some_and(|extension| extension == "app"))
}

/// Whether this process opens what only Full Disk Access opens: files macOS never stops to ask
/// about, only refuses. `None` where none of them is there to try.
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

/// What System Settings calls the list of programs that may record the screen: from macOS 15,
/// the list that also has the system's sound.
fn screen_recording() -> &'static str {
    if major_version().is_some_and(|major| major >= 15) {
        "Screen & System Audio Recording"
    } else {
        "Screen Recording"
    }
}

/// macOS's version's first number.
fn major_version() -> Option<u32> {
    let mut buffer = [0u8; 32];
    let mut size = buffer.len();
    // SAFETY: the name is a C string, and the buffer is as long as `size` says.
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
