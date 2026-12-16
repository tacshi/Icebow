//! Silences spurious macOS AppKit `NSBeep()` calls on unhandled copy probes, bare modifier
//! transitions (for example, SelectionBar or PopClip triggering on `Option` and falling back to a
//! synthetic `⌘C` when Icebow's focused view has no active text selection), and key repeats arriving
//! while Icebow has no key window (such as when minimized with a Bluetooth TV remote connected).
//!
//! All real copy paths (`RichEditor`, `Edit -> Copy`, `NshView::copy:`, `NSTextView::copy:`,
//! `PictureViewer`, `WKWebView`) execute *before* AppKit reaches `NSResponder::noResponderFor:` or
//! `NSResponder::doCommandBySelector:@selector(noop:)`, so silencing only those terminal fallback
//! paths preserves every copy action, menu validation state, and pasteboard behavior untouched.

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyEventKind {
    KeyDown,
    FlagsChanged,
    Other,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct KeyMods {
    pub(crate) command: bool,
    pub(crate) control: bool,
    pub(crate) option: bool,
    pub(crate) shift: bool,
}

/// macOS virtual key code for ANSI `C` (`kVK_ANSI_C`).
#[cfg(any(target_os = "macos", test))]
const KEY_CODE_C: u16 = 0x08;
/// Contiguous macOS virtual key codes for modifier keys (`kVK_RightCommand` ..= `kVK_Function`,
/// including Left/Right Command, Shift, CapsLock, Option, Control, and Fn).
#[cfg(any(target_os = "macos", test))]
const KEY_CODE_MODIFIER_FIRST: u16 = 0x36;
#[cfg(any(target_os = "macos", test))]
const KEY_CODE_MODIFIER_LAST: u16 = 0x3F;

/// Returns `true` when an unhandled terminal responder fallback (`noResponderFor:keyDown:` or
/// `doCommandBySelector:noop:`) for `kind`/`key_code`/`chars_ignoring_modifiers`/`mods` should be
/// silently ignored instead of triggering `NSBeep()`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn should_silence_unhandled_key(
    kind: KeyEventKind,
    key_code: u16,
    chars_ignoring_modifiers: Option<&str>,
    mods: KeyMods,
    has_key_window: bool,
) -> bool {
    match kind {
        KeyEventKind::FlagsChanged => true,
        KeyEventKind::Other => false,
        KeyEventKind::KeyDown => {
            if !has_key_window {
                return true;
            }
            if (KEY_CODE_MODIFIER_FIRST..=KEY_CODE_MODIFIER_LAST).contains(&key_code) {
                return true;
            }
            let is_copy_mods = mods.command && !mods.control && !mods.shift;
            let is_c_key =
                key_code == KEY_CODE_C || chars_ignoring_modifiers.is_some_and(|c| c.eq_ignore_ascii_case("c"));
            is_copy_mods && is_c_key
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn install() {
    macos::install();
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn install() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::{Once, OnceLock};

    use objc2::{
        MainThreadMarker,
        ffi::method_setImplementation,
        runtime::{AnyClass, AnyObject, Imp, Method, Sel},
        sel,
    };
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};

    use super::{KeyEventKind, KeyMods, should_silence_unhandled_key};

    type SelHandler = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, Sel);

    static INSTALL: Once = Once::new();
    static ORIG_NO_RESPONDER: OnceLock<SelHandler> = OnceLock::new();
    static ORIG_DO_COMMAND: OnceLock<SelHandler> = OnceLock::new();

    pub(super) fn install() {
        INSTALL.call_once(|| {
            let Some(responder) = AnyClass::get(c"NSResponder") else { return };
            // SAFETY: `NSResponder` defines both `-noResponderFor:` and `-doCommandBySelector:`
            // with signature `void (*)(id, SEL, SEL)`. We record each original IMP before
            // replacing it so every non-matching call forwards identically.
            unsafe {
                swizzle(responder, sel!(noResponderFor:), &ORIG_NO_RESPONDER, no_responder_for);
                swizzle(responder, sel!(doCommandBySelector:), &ORIG_DO_COMMAND, do_command_by_selector);
            }
        });
    }

    unsafe fn swizzle(
        cls: &'static AnyClass,
        selector: Sel,
        slot: &'static OnceLock<SelHandler>,
        replacement: SelHandler,
    ) {
        let Some(method) = cls.instance_method(selector) else { return };
        let orig_imp: Imp = method.implementation();
        let orig: SelHandler = unsafe { std::mem::transmute::<Imp, SelHandler>(orig_imp) };
        let _ = slot.set(orig);
        let new_imp: Imp = unsafe { std::mem::transmute::<SelHandler, Imp>(replacement) };
        let _ = unsafe { method_setImplementation(method as *const Method, new_imp) };
    }

    fn current_event_should_silence() -> bool {
        let Some(mtm) = MainThreadMarker::new() else { return false };
        let app = NSApplication::sharedApplication(mtm);
        let Some(event) = app.currentEvent() else { return false };
        let has_key_window = app.keyWindow().is_some();
        event_should_silence(&event, has_key_window)
    }

    fn event_should_silence(event: &NSEvent, has_key_window: bool) -> bool {
        let kind = match event.r#type() {
            NSEventType::KeyDown => KeyEventKind::KeyDown,
            NSEventType::FlagsChanged => KeyEventKind::FlagsChanged,
            _ => KeyEventKind::Other,
        };
        let flags = event.modifierFlags();
        let mods = KeyMods {
            command: flags.contains(NSEventModifierFlags::Command),
            control: flags.contains(NSEventModifierFlags::Control),
            option: flags.contains(NSEventModifierFlags::Option),
            shift: flags.contains(NSEventModifierFlags::Shift),
        };
        let key_code = match kind {
            KeyEventKind::KeyDown | KeyEventKind::FlagsChanged => event.keyCode(),
            KeyEventKind::Other => 0,
        };
        let chars = if kind == KeyEventKind::KeyDown {
            event.charactersIgnoringModifiers().map(|s| s.to_string())
        } else {
            None
        };
        should_silence_unhandled_key(kind, key_code, chars.as_deref(), mods, has_key_window)
    }

    unsafe extern "C-unwind" fn no_responder_for(this: *mut AnyObject, cmd: Sel, event_selector: Sel) {
        if event_selector == sel!(keyDown:) && current_event_should_silence() {
            return;
        }
        if let Some(orig) = ORIG_NO_RESPONDER.get() {
            unsafe { orig(this, cmd, event_selector) };
        }
    }

    unsafe extern "C-unwind" fn do_command_by_selector(this: *mut AnyObject, cmd: Sel, selector: Sel) {
        if selector == sel!(noop:) && current_event_should_silence() {
            return;
        }
        if let Some(orig) = ORIG_DO_COMMAND.get() {
            unsafe { orig(this, cmd, selector) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: KeyMods = KeyMods { command: true, control: false, option: false, shift: false };
    const CMD_OPT: KeyMods = KeyMods { command: true, control: false, option: true, shift: false };
    const CMD_SHIFT: KeyMods = KeyMods { command: true, control: false, option: false, shift: true };
    const NONE: KeyMods = KeyMods { command: false, control: false, option: false, shift: false };

    #[test]
    fn silences_unhandled_copy_probes_and_modifier_events() {
        assert!(should_silence_unhandled_key(KeyEventKind::KeyDown, KEY_CODE_C, Some("c"), CMD, true));
        assert!(should_silence_unhandled_key(KeyEventKind::KeyDown, KEY_CODE_C, Some("c"), CMD_OPT, true));
        // Alternate keyboard layouts where `c` is at a different physical key code (e.g. Dvorak).
        assert!(should_silence_unhandled_key(KeyEventKind::KeyDown, 0x22, Some("c"), CMD, true));
        // Bare Option / modifier transitions or synthetic modifier keyDowns never beep.
        assert!(should_silence_unhandled_key(
            KeyEventKind::FlagsChanged,
            0x3A,
            None,
            KeyMods { option: true, ..NONE },
            true
        ));
        assert!(should_silence_unhandled_key(
            KeyEventKind::KeyDown,
            0x3A,
            None,
            KeyMods { option: true, ..NONE },
            true
        ));
        assert!(should_silence_unhandled_key(
            KeyEventKind::KeyDown,
            0x3D,
            None,
            KeyMods { option: true, ..NONE },
            true
        ));
        // Unhandled key repeats while minimized (no key window) never beep.
        assert!(should_silence_unhandled_key(KeyEventKind::KeyDown, 0x60, None, NONE, false));
    }

    #[test]
    fn preserves_normal_unhandled_keys() {
        assert!(!should_silence_unhandled_key(KeyEventKind::KeyDown, 0x00, Some("a"), NONE, true));
        assert!(!should_silence_unhandled_key(KeyEventKind::KeyDown, 0x00, Some("a"), CMD, true));
        assert!(!should_silence_unhandled_key(KeyEventKind::KeyDown, KEY_CODE_C, Some("c"), CMD_SHIFT, true));
        assert!(!should_silence_unhandled_key(KeyEventKind::KeyDown, KEY_CODE_C, Some("c"), NONE, true));
        assert!(!should_silence_unhandled_key(KeyEventKind::Other, KEY_CODE_C, Some("c"), CMD, true));
        assert!(!should_silence_unhandled_key(KeyEventKind::Other, KEY_CODE_C, Some("c"), CMD, false));
    }
}
