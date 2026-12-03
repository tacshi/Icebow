use dispatch2::DispatchQueue;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

use crate::prefs::AppIcon;

fn picture(icon: AppIcon) -> &'static [u8] {
    match icon {
        AppIcon::Ink => include_bytes!("ink.png"),
        AppIcon::Sea => include_bytes!("sea.png"),
        AppIcon::Sun => include_bytes!("sun.png"),
        AppIcon::Night => include_bytes!("night.png"),
    }
}

pub(super) fn show(icon: AppIcon) {
    DispatchQueue::main().exec_async(move || {
        let Some(main) = MainThreadMarker::new() else { return };
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(picture(icon))) else { return };
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
    });
}
