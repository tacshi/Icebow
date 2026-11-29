//! The icon on a phone: the home screen's picture of the app. Ink is the app's own icon. The
//! others are alternate icons, which NSH cannot name: an iPhone build carries them only once
//! `scripts/ios-icons.sh` has put them in what NSH packaged (`scripts/run-ios.sh`,
//! `scripts/run-simulator.sh`).
//! The system keeps the one chosen, and tells the person each time it changes.

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_foundation::NSString;
use objc2_ui_kit::UIApplication;

use super::AppIcon;

/// Whether this build carries the alternate icons: the script puts each one's picture beside
/// the program, under the name its Info.plist gives it.
pub(super) fn offered() -> bool {
    let Some(app) = std::env::current_exe().ok().and_then(|program| program.parent().map(|app| app.to_owned())) else {
        return false;
    };
    AppIcon::ALL.into_iter().filter(|icon| *icon != AppIcon::Ink).all(|icon| {
        let picture = format!("{}60x60@2x.png", icon.key());
        app.join(picture).exists()
    })
}

/// Asks the system for `icon`, on the main thread, where UIKit is used. Asking for the one it
/// shows already asks nothing: the system would tell the person all the same.
pub(super) fn show(icon: AppIcon) {
    DispatchQueue::main().exec_async(move || {
        let Some(main) = MainThreadMarker::new() else { return };
        let app = UIApplication::sharedApplication(main);
        if !app.supportsAlternateIcons() {
            return;
        }
        let wanted = (icon != AppIcon::Ink).then(|| icon.key());
        let shown = app.alternateIconName().map(|name| name.to_string());
        if shown.as_deref() == wanted {
            return;
        }
        let name = wanted.map(NSString::from_str);
        app.setAlternateIconName_completionHandler(name.as_deref(), None);
    });
}
