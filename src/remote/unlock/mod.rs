#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
use ios as system;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BiometryKind {
    FaceId,
    TouchId,
    OpticId,
    None,
}

impl BiometryKind {
    fn from_la_type(value: isize) -> Self {
        match value {
            1 => Self::TouchId,
            2 => Self::FaceId,
            4 => Self::OpticId,
            _ => Self::None,
        }
    }
}

/// The device's biometric hardware, independent of enrollment or temporary lockout.
pub(crate) fn biometry_kind() -> BiometryKind {
    #[cfg(all(target_os = "ios", not(test)))]
    let raw = {
        static BIOMETRY: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
        *BIOMETRY.get_or_init(ios::biometry_type)
    };
    #[cfg(any(not(target_os = "ios"), test))]
    let raw = 0;
    BiometryKind::from_la_type(raw)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_known_biometry_and_defaults_to_generic_copy() {
        assert_eq!(BiometryKind::from_la_type(1), BiometryKind::TouchId);
        assert_eq!(BiometryKind::from_la_type(2), BiometryKind::FaceId);
        assert_eq!(BiometryKind::from_la_type(4), BiometryKind::OpticId);
        assert_eq!(BiometryKind::from_la_type(3), BiometryKind::None);
        assert_eq!(biometry_kind(), BiometryKind::None);
    }
}
