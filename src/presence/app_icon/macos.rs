use dispatch2::DispatchQueue;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

use crate::prefs::AppIcon;

fn picture(icon: AppIcon) -> &'static [u8] {
    match icon {
        AppIcon::Midnight => include_bytes!("midnight.png"),
        AppIcon::Frost => include_bytes!("frost.png"),
        AppIcon::Glacier => include_bytes!("glacier.png"),
        AppIcon::Obsidian => include_bytes!("obsidian.png"),
    }
}

pub(super) fn show(icon: AppIcon) {
    DispatchQueue::main().exec_async(move || {
        let Some(main) = MainThreadMarker::new() else { return };
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(picture(icon))) else { return };
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
    });
}
