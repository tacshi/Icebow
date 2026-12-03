#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "macos")]
mod macos;

use crate::prefs::AppIcon;

pub(super) fn can_change() -> bool {
    #[cfg(target_os = "macos")]
    return true;
    #[cfg(target_os = "ios")]
    return ios::offered();
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    false
}

pub(super) fn show(icon: AppIcon) {
    #[cfg(target_os = "macos")]
    macos::show(icon);
    #[cfg(target_os = "ios")]
    ios::show(icon);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = icon;
}
