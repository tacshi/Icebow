#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
use ios as system;

pub(crate) fn keeps() -> bool {
    cfg!(target_os = "ios")
}

pub(crate) fn kept(host: &str) -> bool {
    system::kept(host)
}

pub(crate) fn keep(host: &str, password: &str) -> Result<(), String> {
    system::keep(host, password)
}

pub(crate) fn recall(host: &str, reason: &str) -> Result<Option<String>, String> {
    system::recall(host, reason)
}

pub(crate) fn forget(host: &str) {
    system::forget(host)
}

#[cfg(not(target_os = "ios"))]
mod system {
    pub(super) fn kept(_: &str) -> bool {
        false
    }

    pub(super) fn keep(_: &str, _: &str) -> Result<(), String> {
        Err(crate::i18n::tr_string("app.unlock.this_device_does_not_keep_a_computers_pa"))
    }

    pub(super) fn recall(_: &str, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub(super) fn forget(_: &str) {}
}
