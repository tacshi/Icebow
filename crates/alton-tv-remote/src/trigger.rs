//! Physical TV remote buttons, tap/double-tap/hold gestures, and canonical trigger strings.

/// Physical buttons on a native HID TV remote (such as the 13-button Xiaomi Bluetooth Voice Remote
/// `0x2717:0x32B8` and standard Android TV / BLE HID remotes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteButton {
    Power,
    Mic,
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Home,
    Menu,
    VolUp,
    VolDown,
    Tv,
}

impl RemoteButton {
    pub const ALL: [Self; 13] = [
        Self::Power,
        Self::Mic,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::Ok,
        Self::Back,
        Self::Home,
        Self::Menu,
        Self::VolUp,
        Self::VolDown,
        Self::Tv,
    ];

    pub fn canonical(self) -> &'static str {
        match self {
            Self::Power => "power",
            Self::Mic => "mic",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::Ok => "ok",
            Self::Back => "back",
            Self::Home => "home",
            Self::Menu => "menu",
            Self::VolUp => "vol_up",
            Self::VolDown => "vol_down",
            Self::Tv => "tv",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "power" | "pwr" => Some(Self::Power),
            "mic" | "voice" | "assistant" => Some(Self::Mic),
            "up" | "dpad_up" => Some(Self::Up),
            "down" | "dpad_down" => Some(Self::Down),
            "left" | "dpad_left" => Some(Self::Left),
            "right" | "dpad_right" => Some(Self::Right),
            "ok" | "select" | "center" | "enter" => Some(Self::Ok),
            "back" | "return" => Some(Self::Back),
            "home" => Some(Self::Home),
            "menu" | "options" => Some(Self::Menu),
            "vol_up" | "volup" | "plus" | "ch_up" => Some(Self::VolUp),
            "vol_down" | "voldown" | "minus" | "ch_down" => Some(Self::VolDown),
            "tv" | "live_tv" | "guide" => Some(Self::Tv),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Power => "\u{23fb}",
            Self::Mic => "Mic",
            Self::Up => "\u{25b2}",
            Self::Down => "\u{25bc}",
            Self::Left => "\u{25c0}",
            Self::Right => "\u{25b6}",
            Self::Ok => "OK",
            Self::Back => "<",
            Self::Home => "\u{2302}",
            Self::Menu => "\u{2261}",
            Self::VolUp => "+",
            Self::VolDown => "\u{2212}",
            Self::Tv => "TV",
        }
    }
}

/// Gesture kind on a native HID TV remote button: single tap, double tap, or long-press hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteGesture {
    Tap,
    DoubleTap,
    Hold,
}

/// A native HID TV remote button trigger: a tap (`remote:ok`), double tap (`remote:2x+menu`), or
/// long-press hold (`remote:hold+ok`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RemoteTrigger {
    pub button: RemoteButton,
    pub gesture: RemoteGesture,
}

impl RemoteTrigger {
    pub const fn tap(button: RemoteButton) -> Self {
        Self { button, gesture: RemoteGesture::Tap }
    }

    pub const fn double_tap(button: RemoteButton) -> Self {
        Self { button, gesture: RemoteGesture::DoubleTap }
    }

    pub const fn hold(button: RemoteButton) -> Self {
        Self { button, gesture: RemoteGesture::Hold }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let body = raw.trim().strip_prefix("remote:")?;
        if let Some(rest) = body.strip_prefix("hold+") {
            Some(Self::hold(RemoteButton::parse(rest)?))
        } else if let Some(rest) = body.strip_prefix("2x+").or_else(|| body.strip_prefix("double+")) {
            Some(Self::double_tap(RemoteButton::parse(rest)?))
        } else {
            Some(Self::tap(RemoteButton::parse(body)?))
        }
    }

    pub fn canonical(self) -> String {
        match self.gesture {
            RemoteGesture::Tap => format!("remote:{}", self.button.canonical()),
            RemoteGesture::DoubleTap => format!("remote:2x+{}", self.button.canonical()),
            RemoteGesture::Hold => format!("remote:hold+{}", self.button.canonical()),
        }
    }

    pub fn label(self) -> String {
        match self.gesture {
            RemoteGesture::Tap => self.button.label().to_owned(),
            RemoteGesture::DoubleTap => format!("2\u{00d7} {}", self.button.label()),
            RemoteGesture::Hold => format!("Hold {}", self.button.label()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_displays_remote_taps_double_taps_and_holds() {
        let ok = RemoteTrigger::parse("remote:ok").unwrap();
        assert_eq!(ok.canonical(), "remote:ok");
        assert_eq!(ok.label(), "OK");

        let hold_ok = RemoteTrigger::parse("remote:hold+ok").unwrap();
        assert_eq!(hold_ok.canonical(), "remote:hold+ok");
        assert_eq!(hold_ok.label(), "Hold OK");
        assert_ne!(ok, hold_ok);

        let double_menu = RemoteTrigger::parse("remote:2x+menu").unwrap();
        assert_eq!(double_menu.canonical(), "remote:2x+menu");
        assert_eq!(double_menu.label(), "2\u{00d7} \u{2261}");
        assert_eq!(RemoteTrigger::parse("remote:double+menu"), Some(double_menu));

        for btn in RemoteButton::ALL {
            let tap = RemoteTrigger::tap(btn);
            assert_eq!(RemoteTrigger::parse(&tap.canonical()), Some(tap));
        }
    }
}
