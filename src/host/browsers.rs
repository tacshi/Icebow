//! Opening a host's Icebow in browsers.

use icebow_proto::WebDoor;

use super::*;

impl Host {
    /// Whether the host can be opened in browsers.
    pub(crate) fn can_open_in_browsers(&self) -> bool {
        self.opens_in_browsers.get()
    }

    /// Whether it is open to them.
    pub(crate) fn is_open_in_browsers(&self) -> bool {
        self.settings().is_some_and(|settings| settings.web.is_some())
    }

    pub(crate) fn set_open_in_browsers(&self, open: bool) {
        self.command(Call::SetWeb { web: open.then(WebDoor::default) });
    }

    /// Asks for an address that lets one browser in: it is opened once the host gives it.
    pub(crate) fn let_browser_in(&self) {
        self.command(Call::OpenWeb {});
    }

    pub(super) fn hear_web_address(&self, address: String) {
        if crate::ui::is_safe_http_url(&address) {
            drop(open_url(address));
        }
    }
}
