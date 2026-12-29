//! The dialog macOS shows for Touch ID or a password, as `sudo` does, and answering it from afar.
//!
//! Nothing can stand in for the finger on the Mac's own sensor, but the dialog takes the password
//! too. The password goes straight into the dialog's own field through Accessibility, never through
//! the keyboard: typed keys land in whichever window has the focus, and the field does not have it
//! even once "Use Password…" is pressed.

use std::{
    ffi::{CStr, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use icebow_proto::PasswordAsk;

use super::{
    Asker, CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFBooleanGetTypeID, CFBooleanGetValue,
    CFGetTypeID, Owned, PASSWORD_ASKER, Ref, UTF8, askers, may_move, stands_at, string, text, told, wake,
};

const GONE: &str = "That computer is no longer asking for the password.";
const NOT_TAKEN: &str = "That computer did not take the password.";
const NOT_FILLED: &str = "The password could not be filled in on that computer. View its screen to answer it there.";
const NOT_CANCELLED: &str = "That dialog could not be cancelled. View the computer\u{2019}s screen to answer it there.";

/// Only macOS itself puts programs here, so nothing else that calls itself `SecurityAgent` is given
/// a password.
const SYSTEM: &str = "/System/Library/";
/// How deep in a window its texts and buttons are looked for, and how many elements are looked at.
const DEEPEST: usize = 8;
const MOST: usize = 120;
const LOOKS_EVERY: Duration = Duration::from_millis(40);
const FIELD_WITHIN: Duration = Duration::from_secs(2);
const CLOSES_WITHIN: Duration = Duration::from_secs(3);
/// The field tells the dialog what it holds a moment after it is filled in, and the dialog turns
/// its buttons off a moment after one is pressed.
const TAKES_IN: Duration = Duration::from_millis(200);
/// macOS takes about two seconds to turn a wrong password down, and longer where a directory server
/// knows the person.
const CHECKED_WITHIN: Duration = Duration::from_secs(10);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(process: i32) -> Ref;
    fn AXUIElementPerformAction(element: Ref, action: Ref) -> i32;
    fn AXUIElementSetAttributeValue(element: Ref, attribute: Ref, value: Ref) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(object: Ref) -> Ref;
    fn CFStringCreateWithBytes(allocator: Ref, bytes: *const u8, length: isize, encoding: u32, external: u8) -> Ref;
}

unsafe extern "C" {
    fn proc_pidpath(process: i32, buffer: *mut c_void, size: u32) -> i32;
}

/// What the dialog waits for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waits {
    /// Touch ID, with a button that leads on to the password.
    Touch,
    Password,
}

/// What a dialog with these `buttons`, from top to bottom, waits for, when it is one known here.
/// Its words are in the computer's language, so none are looked for: a button that leads on to
/// more, and so allows nothing yet, ends in an ellipsis in all of them, one in the middle of the
/// line in Traditional Chinese. Any other dialog is left to the person, as one that offers "Always
/// Allow" is.
fn waits_for(has_field: bool, buttons: &[String]) -> Option<Waits> {
    let [first, _cancel] = buttons else { return None };
    let leads_on = first.ends_with(['\u{2026}', '\u{22ef}']) || first.ends_with("...");
    match (has_field, leads_on) {
        (true, false) => Some(Waits::Password),
        (false, true) => Some(Waits::Touch),
        _ => None,
    }
}

/// The dialog as Accessibility reads it.
#[derive(Default)]
struct Dialog {
    says: Vec<String>,
    field: Option<Owned>,
    buttons: Vec<(String, Owned)>,
}

impl Dialog {
    /// Reads the dialog in `asker`'s window. While the screen is locked, macOS answers with the
    /// program where its window should be, which reads as nothing.
    fn read(asker: &Asker) -> Option<Self> {
        let program = Owned::new(unsafe { AXUIElementCreateApplication(asker.process?) })?;
        let window = listed(program.0, c"AXWindows")
            .into_iter()
            .find(|window| word(window.0, c"AXRole") == "AXWindow" && stands_at(window.0, &asker.bounds))?;
        let mut dialog = Self::default();
        dialog.take_in(&window, 0, &mut 0);
        Some(dialog)
    }

    fn take_in(&mut self, element: &Owned, depth: usize, seen: &mut usize) {
        for child in listed(element.0, c"AXChildren") {
            *seen += 1;
            if *seen > MOST {
                return;
            }
            match word(child.0, c"AXRole").as_str() {
                "AXButton" => self.buttons.push((name(child.0), child)),
                "AXStaticText" => self.says.push(word(child.0, c"AXValue")),
                "AXTextField" if word(child.0, c"AXSubrole") == "AXSecureTextField" => self.field = Some(child),
                _ if depth < DEEPEST => self.take_in(&child, depth + 1, seen),
                _ => {}
            }
        }
    }

    fn waits_for(&self) -> Option<Waits> {
        let names: Vec<String> = self.buttons.iter().map(|(name, _)| name.clone()).collect();
        waits_for(self.field.is_some(), &names)
    }

    /// Who asks, and for what, in the computer's language.
    fn words(&self) -> String {
        self.says.iter().find(|words| !words.trim().is_empty()).cloned().unwrap_or_default()
    }

    /// Presses the button that leads on to the password, or that hands it in.
    fn go_on(&self) -> bool {
        self.buttons.first().is_some_and(|(_, first)| press(first))
    }

    fn cancel(&self) -> bool {
        self.waits_for().and(self.buttons.last()).is_some_and(|(_, last)| press(last))
    }

    fn fill(&self, password: &str) -> bool {
        self.field.as_ref().is_some_and(|field| fill(field, password))
    }

    /// Whether it is finding out if the password is right: its buttons are off until it knows.
    fn checks(&self) -> bool {
        self.buttons.iter().any(|(_, button)| !enabled(button))
    }
}

/// Each element that `element` lists under the name `attribute`.
fn listed(element: Ref, attribute: &CStr) -> Vec<Owned> {
    let Some(all) = told(element, attribute) else { return Vec::new() };
    unsafe {
        if CFGetTypeID(all.0) != CFArrayGetTypeID() {
            return Vec::new();
        }
        let each = (0..CFArrayGetCount(all.0)).map(|at| CFArrayGetValueAtIndex(all.0, at));
        each.filter(|element| !element.is_null()).filter_map(|element| Owned::new(CFRetain(element))).collect()
    }
}

/// What `element` tells in words under the name `attribute`, or nothing.
fn word(element: Ref, attribute: &CStr) -> String {
    told(element, attribute).and_then(|value| string(value.0)).unwrap_or_default()
}

fn name(button: Ref) -> String {
    let title = word(button, c"AXTitle");
    if title.is_empty() { word(button, c"AXDescription") } else { title }
}

fn press(button: &Owned) -> bool {
    text(c"AXPress").is_some_and(|press| unsafe { AXUIElementPerformAction(button.0, press.0) } == 0)
}

fn enabled(button: &Owned) -> bool {
    told(button.0, c"AXEnabled")
        .is_some_and(|value| unsafe { CFGetTypeID(value.0) == CFBooleanGetTypeID() && CFBooleanGetValue(value.0) != 0 })
}

fn fill(field: &Owned, password: &str) -> bool {
    let words = Owned::new(unsafe {
        CFStringCreateWithBytes(std::ptr::null(), password.as_ptr(), password.len() as isize, UTF8, 0)
    });
    words
        .zip(text(c"AXValue"))
        .is_some_and(|(words, value)| unsafe { AXUIElementSetAttributeValue(field.0, value.0, words.0) == 0 })
}

fn is_macos_own(process: i32) -> bool {
    let mut path = [0u8; 4096];
    let length = unsafe { proc_pidpath(process, path.as_mut_ptr().cast::<c_void>(), path.len() as u32) };
    usize::try_from(length)
        .ok()
        .and_then(|length| path.get(..length))
        .is_some_and(|path| Path::new(std::ffi::OsStr::from_bytes(path)).starts_with(SYSTEM))
}

fn asker() -> Option<Asker> {
    askers().into_iter().find(|asker| asker.owner == PASSWORD_ASKER && asker.process.is_some_and(is_macos_own))
}

/// The dialog in `window`, when it is still there.
fn asked_in(window: u64) -> Option<Asker> {
    asker().filter(|asker| asker.window == Some(window))
}

/// What `find` finds, looked for until `patience` runs out.
fn within<T>(patience: Duration, mut find: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + patience;
    loop {
        if let Some(found) = find() {
            return Some(found);
        }
        if Instant::now() >= until {
            return None;
        }
        sleep(LOOKS_EVERY);
    }
}

/// The dialog that waits for Touch ID or the password now, if it can be answered from afar.
pub(in crate::machine::screen) fn ask() -> Option<PasswordAsk> {
    let asker = asker()?;
    let dialog = Dialog::read(&asker)?;
    dialog.waits_for()?;
    Some(PasswordAsk { window: asker.window?, says: dialog.words() })
}

/// Gives the dialog in `window` the password and waits for macOS to take it.
pub(in crate::machine::screen) fn give(window: u64, password: &str) -> Result<()> {
    may_move()?;
    wake();
    let dialog = || asked_in(window).and_then(|asker| Dialog::read(&asker));
    let Some(now) = dialog() else { bail!(GONE) };
    let ready = match now.waits_for() {
        Some(Waits::Password) => Some(now),
        Some(Waits::Touch) if now.go_on() => {
            within(FIELD_WITHIN, || dialog().filter(|dialog| dialog.waits_for() == Some(Waits::Password)))
        }
        _ => None,
    };
    let hand_in = |dialog: Dialog| {
        dialog.fill(password) && {
            sleep(TAKES_IN);
            dialog.go_on()
        }
    };
    if !ready.is_some_and(hand_in) {
        bail!(NOT_FILLED)
    }
    sleep(TAKES_IN);
    let taken = within(CHECKED_WITHIN, || match asked_in(window) {
        None => Some(true),
        Some(asker) => Dialog::read(&asker).filter(|dialog| !dialog.checks()).map(|_| false),
    });
    if taken != Some(true) {
        bail!(NOT_TAKEN)
    }
    Ok(())
}

/// Cancels the dialog in `window` and waits for it to close. The program that asked goes on as if
/// the person had: `sudo` asks for the password in its terminal next.
pub(in crate::machine::screen) fn cancel(window: u64) -> Result<()> {
    may_move()?;
    wake();
    let Some(dialog) = asked_in(window).and_then(|asker| Dialog::read(&asker)) else { bail!(GONE) };
    let closed = || asked_in(window).is_none().then_some(());
    if !dialog.cancel() || within(CLOSES_WITHIN, closed).is_none() {
        bail!(NOT_CANCELLED)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(has_field: bool, buttons: &[&str]) -> Option<Waits> {
        waits_for(has_field, &buttons.iter().map(|&name| name.to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn a_dialog_for_touch_id_or_the_password_is_known_in_any_language() {
        for first in [
            "Use Password\u{2026}",
            "使用密码\u{2026}",
            "使用密碼\u{22ef}",
            "パスワードを使用\u{2026}",
            "Passwort verwenden\u{a0}\u{2026}",
            "Use Password...",
        ] {
            assert_eq!(waits(false, &[first, "Cancel"]), Some(Waits::Touch), "{first}");
        }
        assert_eq!(waits(true, &["Allow", "Cancel"]), Some(Waits::Password));
        assert_eq!(waits(true, &["好", "取消"]), Some(Waits::Password));
    }

    #[test]
    fn a_dialog_that_could_allow_something_by_a_press_is_left_to_the_person() {
        assert_eq!(waits(false, &["Allow", "Deny"]), None);
        assert_eq!(waits(false, &["Always Allow", "Deny", "Allow"]), None);
        assert_eq!(waits(true, &["Always Allow", "Deny", "Allow"]), None);
        assert_eq!(waits(false, &["OK"]), None);
        assert_eq!(waits(false, &[]), None);
    }

    #[test]
    fn only_a_program_of_macos_is_taken_for_its_dialog() {
        assert!(!is_macos_own(std::process::id() as i32));
        assert!(!is_macos_own(-1));
    }
}
