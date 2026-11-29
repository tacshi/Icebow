//! The icon on a Mac: the Dock's picture of the app while it runs. When Tern quits, the Dock
//! shows the icon it was packaged with again, and this one from its next start.

use dispatch2::DispatchQueue;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

use super::AppIcon;

/// Each icon as the Dock shows the others beside it: its tile on Apple's grid, with a shadow.
fn picture(icon: AppIcon) -> &'static [u8] {
    match icon {
        AppIcon::Ink => include_bytes!("ink.png"),
        AppIcon::Sea => include_bytes!("sea.png"),
        AppIcon::Sun => include_bytes!("sun.png"),
        AppIcon::Night => include_bytes!("night.png"),
    }
}

/// Gives the Dock `icon`, on the main thread, where AppKit is used.
pub(super) fn show(icon: AppIcon) {
    DispatchQueue::main().exec_async(move || {
        let Some(main) = MainThreadMarker::new() else { return };
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(picture(icon))) else { return };
        // SAFETY: an image is given, never none.
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
    });
}
