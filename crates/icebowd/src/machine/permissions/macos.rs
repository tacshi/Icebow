use std::{
    ffi::{CStr, OsString, c_char, c_int, c_void},
    io::ErrorKind,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Permission, PermissionStep, Permissions};

const ACCESSIBILITY: &str = "accessibility";
const SCREEN: &str = "screen";
const FILES: &str = "files";

const FULL_DISK_ACCESS: &str = "Full Disk Access";

const LONGEST_PATH: usize = 4 * 1024;

const EVERY_IMAGE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX - 1);

#[repr(C)]
struct Callbacks {
    _private: [u8; 0],
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn CGRequestScreenCaptureAccess() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: Callbacks;
    static kCFTypeDictionaryValueCallBacks: Callbacks;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: isize,
        key_callbacks: *const Callbacks,
        value_callbacks: *const Callbacks,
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
    let called = called(&responsible());
    let version = version();
    let needed = vec![
        permission(Kind::Control, version, &called, Some(unsafe { AXIsProcessTrusted() } != 0)),
        permission(Kind::Screen, version, &called, Some(unsafe { CGPreflightScreenCaptureAccess() } != 0)),
        permission(Kind::Files, version, &called, opens_everything()),
    ];
    Permissions { program: called, needed }
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Control,
    Screen,
    Files,
}

/// macOS's version, as major and minor. 27.3 replaced the switch for controlling other apps, and
/// the one for every file, with a longer way past its protections.
type Version = (u32, u32);

const OVERRIDES: Version = (27, 3);

fn permission(kind: Kind, version: Version, called: &str, allowed: Option<bool>) -> Permission {
    let overrides = version >= OVERRIDES;
    let (id, name, title, about, warning) = match kind {
        Kind::Control => (
            ACCESSIBILITY,
            control(version),
            "Use your apps",
            "Click and type in other apps, like trying out the app an agent just built.",
            if overrides {
                "macOS shows red warnings on the way, and they are accurate: an agent could then see and do \
                 anything you can on this Mac. Allow it only if you want that."
            } else {
                "An agent could then see and do anything you can in your apps. Allow it only if you want that."
            },
        ),
        Kind::Screen => (
            SCREEN,
            screen_recording(version),
            "See your screen",
            "Take screenshots and recordings, so an agent can check how its work looks.",
            "Agents can then see whatever is on your screen, including other apps and messages.",
        ),
        Kind::Files => (
            FILES,
            FULL_DISK_ACCESS,
            "Open all your files",
            "Work in Documents, Desktop, and Downloads without macOS stopping to ask.",
            "Agents can then read, change, and delete your files without asking.",
        ),
    };
    let steps = steps(kind, version, called);
    let how = if allowed == Some(true) { String::new() } else { in_words(name, &steps) };
    Permission {
        id: id.to_owned(),
        name: name.to_owned(),
        about: about.to_owned(),
        allowed,
        how,
        askable: true,
        title: title.to_owned(),
        warning: warning.to_owned(),
        steps,
    }
}

fn steps(kind: Kind, version: Version, called: &str) -> Vec<PermissionStep> {
    let step = |says: String, tip: String| PermissionStep { says, tip };
    let plain = |says: &str| step(says.to_owned(), String::new());
    let switch = || format!("Turn on the switch next to **{called}**");
    let confirm = || plain("Use **Touch ID** or your password if macOS asks");
    let overrides = version >= OVERRIDES;
    match kind {
        Kind::Control if overrides => vec![
            plain("Click **+** below the app list"),
            step(
                format!("Choose **{called}** under **Recently Requested**"),
                format!("Not there? Click **Choose App\u{2026}** and pick {called}."),
            ),
            step(
                "Click **Override System Protections**".to_owned(),
                format!("Not the blue **Choose Apps** button, which limits {called} to the apps you pick."),
            ),
            plain("Read and click **OK** for each warning, then **Allow System & App Protection Override**"),
            plain("Use **Touch ID**, or enter your password and click **Modify Settings**"),
        ],
        Kind::Control => vec![
            step(
                switch(),
                format!(
                    "Not in the list? Click **+** and choose {called}. If macOS shows its own message first, \
                     choose **Open System Settings**."
                ),
            ),
            confirm(),
        ],
        Kind::Screen => {
            let mut tip = format!("Not in the list? Click **+** and choose {called}.");
            if version >= (15, 0) {
                tip.push_str(" Use the top list, not **System Audio Recording Only**.");
            }
            vec![
                step(switch(), tip),
                confirm(),
                step(
                    "If macOS offers to quit and reopen, choose **Later**".to_owned(),
                    "Agents working now carry on.".to_owned(),
                ),
            ]
        }
        Kind::Files if overrides => vec![
            step(
                "Click **Full Disk Access**".to_owned(),
                "Already looking at its list? Go on to the next step.".to_owned(),
            ),
            plain(&format!("Click **+** below the list and choose **{called}**")),
            step(
                "Click **Bypass System Protections**".to_owned(),
                "**Choose Folders** gives only the folders you pick instead.".to_owned(),
            ),
            plain("Click **OK** for each warning, then **Turn On Full Disk Access**"),
            step(
                "Use **Touch ID** or your password".to_owned(),
                "If macOS offers to quit and reopen, choose **Later**.".to_owned(),
            ),
        ],
        Kind::Files => vec![
            step(switch(), "Not in the list? Drag it in from the Finder window that opened.".to_owned()),
            confirm(),
            step(
                "If macOS offers to quit and reopen, choose **Later**".to_owned(),
                "Agents working now carry on.".to_owned(),
            ),
        ],
    }
}

/// The steps as one line, for where they cannot be shown one at a time.
fn in_words(list: &str, steps: &[PermissionStep]) -> String {
    let mut words = format!("In System Settings, Privacy & Security, {list}:");
    for (at, step) in steps.iter().enumerate() {
        words.push_str(&format!(" {}. {}.", at + 1, step.says.replace("**", "")));
    }
    words
}

pub(super) fn ask(id: &str) -> Result<()> {
    // Asking macOS first puts the program in the list, so there is nothing to look for.
    let list = match id {
        ACCESSIBILITY => {
            request_control();
            "Privacy_Accessibility"
        }
        SCREEN => {
            unsafe { CGRequestScreenCaptureAccess() };
            "Privacy_ScreenCapture"
        }
        FILES => "Privacy_AllFiles",
        _ => bail!("macOS has nothing called {id} for Icebow to ask for."),
    };
    open(list)?;
    // Full Disk Access cannot be asked for: before 27.3 the program is dragged into its list.
    if id == FILES && version() < OVERRIDES {
        show_in_finder(&responsible())?;
    }
    Ok(())
}

fn request_control() {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if !options.is_null() {
            AXIsProcessTrustedWithOptions(options);
            CFRelease(options);
        }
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
    let name = match app_of(program) {
        Some(app) => app.file_stem(),
        None => program.file_name(),
    };
    name.map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Icebow\u{2019}s host".to_owned())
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

fn control(version: Version) -> &'static str {
    if version >= OVERRIDES {
        "System & App Protection Override"
    } else if version >= (27, 0) {
        "Device Control and Data Access"
    } else {
        "Accessibility"
    }
}

fn screen_recording(version: Version) -> &'static str {
    if version >= (15, 0) { "Screen & System Audio Recording" } else { "Screen Recording" }
}

/// Zero when macOS does not say, which reads as the oldest.
fn version() -> Version {
    let mut buffer = [0u8; 32];
    let mut size = buffer.len();
    let done = unsafe {
        sysctlbyname(c"kern.osproductversion".as_ptr(), buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0)
    };
    if done != 0 {
        return (0, 0);
    }
    let told = CStr::from_bytes_until_nul(&buffer[..size.min(buffer.len())]).ok().and_then(|told| told.to_str().ok());
    let mut parts = told.unwrap_or_default().split('.').map(|part| part.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_called_by_the_app_it_is_in_as_macos_asks_about_it() {
        let terminal = Path::new("/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal");
        assert_eq!(called(terminal), "Terminal");
        let code = Path::new("/Applications/Visual Studio Code.app/Contents/MacOS/Electron");
        assert_eq!(called(code), "Visual Studio Code");
        assert_eq!(called(Path::new("/Applications/Icebow.app/Contents/MacOS/icebowd")), "Icebow");
        assert_eq!(called(Path::new("/opt/homebrew/bin/tmux")), "tmux");
    }

    #[test]
    fn each_is_asked_for_by_its_own_id_and_says_how_while_it_is_not_allowed() {
        let stand = stand();
        let ids: Vec<_> = stand.needed.iter().map(|permission| permission.id.as_str()).collect();
        assert_eq!(ids, [ACCESSIBILITY, SCREEN, FILES]);
        for permission in &stand.needed {
            assert_eq!(permission.how.is_empty(), permission.allowed == Some(true), "{permission:?}");
            if !permission.how.is_empty() {
                assert!(permission.how.contains(&permission.name) && !permission.how.contains("**"), "{permission:?}");
            }
        }
        assert!(ask("camera").is_err());
    }

    #[test]
    fn each_version_is_told_of_the_list_and_the_clicks_it_shows() {
        let told = |version| {
            let control = permission(Kind::Control, version, "Icebow", Some(false));
            (control.name, control.how.contains("Override System Protections"), control.steps.len())
        };
        assert_eq!(told((14, 6)), ("Accessibility".to_owned(), false, 2));
        assert_eq!(told((27, 2)), ("Device Control and Data Access".to_owned(), false, 2));
        assert_eq!(told((27, 3)), ("System & App Protection Override".to_owned(), true, 5));
        assert_eq!(told((28, 0)), ("System & App Protection Override".to_owned(), true, 5));
    }
}
