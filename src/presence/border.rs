#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use icebow_proto::HostActivity;

/// Which glow mode the native display border should show, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BorderMode {
    /// This computer's screen, mouse, or keyboard is being driven (warm amber).
    Computer,
    Browser,
}

impl BorderMode {
    /// Resolves the local display border mode from this computer's own host activity.
    /// Computer/screen control takes precedence over browser usage.
    pub(crate) fn from_activity(activity: &HostActivity) -> Option<Self> {
        if activity.computer {
            Some(Self::Computer)
        } else if !activity.browser_sessions.is_empty() {
            Some(Self::Browser)
        } else {
            None
        }
    }

    /// RGB color matching Icebow's `theme.json` tokens (`attention` amber / `live` sea-teal).
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) const fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Computer => (0xF2, 0xD4, 0x5C),
            Self::Browser => (0x5F, 0xD0, 0xC5),
        }
    }
}

/// Updates the native display border overlay on this computer.
pub(crate) fn update(mode: Option<BorderMode>) {
    #[cfg(target_os = "macos")]
    macos::update(mode);
    #[cfg(windows)]
    windows::update(mode);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = mode;
}
