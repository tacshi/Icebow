//! Native OS display-edge border glow when this computer's screen/input or a local
//! `agent-browser` session is actively being driven.
//!
//! Renders a click-through, non-activating, capture-excluded overlay around the computer's main
//! display so the person sitting at the computer sees the cue even when Alton is behind another
//! app or minimized.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use alton_proto::HostActivity;

/// Which glow mode the native display border should show, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BorderMode {
    /// This computer's screen, mouse, or keyboard is being driven (warm amber).
    Computer,
    /// A local session is driving an `agent-browser` instance (calm sea-teal).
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

    /// RGB color matching Alton's `theme.json` tokens (`attention` amber / `live` sea-teal).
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

#[cfg(test)]
mod tests {
    use alton_proto::SessionId;

    use super::*;

    #[test]
    fn resolves_computer_over_browser_and_none_when_idle() {
        let idle = HostActivity::default();
        assert_eq!(BorderMode::from_activity(&idle), None);

        let browser = HostActivity {
            computer: false,
            computer_session: None,
            computer_device: None,
            browser_sessions: vec![SessionId("w4".into())],
        };
        assert_eq!(BorderMode::from_activity(&browser), Some(BorderMode::Browser));

        let both = HostActivity {
            computer: true,
            computer_session: Some(SessionId("w2".into())),
            computer_device: None,
            browser_sessions: vec![SessionId("w4".into())],
        };
        assert_eq!(BorderMode::from_activity(&both), Some(BorderMode::Computer));
    }
}
