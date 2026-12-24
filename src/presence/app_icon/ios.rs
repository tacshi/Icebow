use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_foundation::NSString;
use objc2_ui_kit::UIApplication;

use crate::prefs::AppIcon;

pub(super) fn offered() -> bool {
    let Some(app) = std::env::current_exe().ok().and_then(|program| program.parent().map(|app| app.to_owned())) else {
        return false;
    };
    AppIcon::ALL.into_iter().filter(|icon| *icon != AppIcon::default()).all(|icon| {
        let picture = format!("{}60x60@2x.png", icon.key());
        app.join(picture).exists()
    })
}

pub(super) fn show(icon: AppIcon) {
    DispatchQueue::main().exec_async(move || {
        let Some(main) = MainThreadMarker::new() else { return };
        let app = UIApplication::sharedApplication(main);
        if !app.supportsAlternateIcons() {
            return;
        }
        let wanted = (icon != AppIcon::default()).then(|| icon.key());
        let shown = app.alternateIconName().map(|name| name.to_string());
        if shown.as_deref() == wanted {
            return;
        }
        let name = wanted.map(NSString::from_str);
        app.setAlternateIconName_completionHandler(name.as_deref(), None);
    });
}
