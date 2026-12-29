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

    /// Locale key for the short hardware name shown in paired-computer summaries (`" · Touch ID"`,
    /// `" · Face ID"`). Non-iOS and test builds report [`BiometryKind::None`], which falls back to
    /// Face ID.
    pub(crate) fn badge_label_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.unlock.biometry_touch_id",
            Self::OpticId => "app.unlock.biometry_optic_id",
            Self::FaceId | Self::None => "app.unlock.biometry_face_id",
        }
    }

    /// Localized short hardware name shown in paired-computer summaries.
    pub(crate) fn badge_label(self) -> nsh_core::prelude::SharedString {
        crate::i18n::tr(self.badge_label_key())
    }

    /// Locale key for `"Password for <Biometry>"`.
    pub(crate) fn password_for_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.screens_looking.password_for_touch_id",
            Self::OpticId => "app.screens_looking.password_for_optic_id",
            Self::FaceId | Self::None => "app.screens_looking.password_for_face_id",
        }
    }

    /// Locale key for `"Save password for <Biometry>"`.
    pub(crate) fn save_password_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.screens_looking.save_password_for_touch_id",
            Self::OpticId => "app.screens_looking.save_password_for_optic_id",
            Self::FaceId | Self::None => "app.screens_looking.save_password_for_face_id",
        }
    }

    /// Locale key for `"Unlock with <Biometry>"`.
    pub(crate) fn unlock_with_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.screens_looking.unlock_with_touch_id",
            Self::OpticId => "app.screens_looking.unlock_with_optic_id",
            Self::FaceId | Self::None => "app.screens_looking.unlock_with_face_id",
        }
    }

    /// Locale key for `"Use <Biometry>"`.
    pub(crate) fn use_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.face_id.use_touch_id",
            Self::OpticId => "app.face_id.use_optic_id",
            Self::FaceId | Self::None => "app.face_id.use_face_id",
        }
    }

    /// Locale key for `"<Biometry> unlock password"` in Settings → Computers.
    pub(crate) fn unlock_password_title_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.settings_paired.touch_id_unlock_password",
            Self::OpticId => "app.settings_paired.optic_id_unlock_password",
            Self::FaceId | Self::None => "app.settings_paired.face_id_unlock_password",
        }
    }

    /// Locale key for the missing-passcode error returned by iOS Keychain setup.
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub(crate) fn no_passcode_error_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.unlock.this_device_has_no_passcode_so_it_cannot_touch_id",
            Self::OpticId => "app.unlock.this_device_has_no_passcode_so_it_cannot_optic_id",
            Self::FaceId | Self::None => "app.unlock.this_device_has_no_passcode_so_it_cannot",
        }
    }

    /// Locale key for the Keychain add failure error (`%{status}`).
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub(crate) fn not_kept_error_key(self) -> &'static str {
        match self {
            Self::TouchId => "app.unlock.this_device_would_not_keep_the_password_touch_id",
            Self::OpticId => "app.unlock.this_device_would_not_keep_the_password_optic_id",
            Self::FaceId | Self::None => "app.unlock.this_device_would_not_keep_the_password",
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

    #[test]
    fn biometry_copy_keys_distinguish_touch_id_face_id_and_optic_id() {
        use crate::i18n::{tr_args_string, tr_string};

        assert_eq!(BiometryKind::TouchId.badge_label().as_str(), "Touch ID");
        assert_eq!(BiometryKind::FaceId.badge_label().as_str(), "Face ID");
        assert_eq!(BiometryKind::OpticId.badge_label().as_str(), "Optic ID");
        assert_eq!(BiometryKind::None.badge_label().as_str(), "Face ID");

        for (kind, expected) in [
            (BiometryKind::TouchId, "Touch ID"),
            (BiometryKind::FaceId, "Face ID"),
            (BiometryKind::OpticId, "Optic ID"),
            (BiometryKind::None, "Face ID"),
        ] {
            for key in [
                kind.password_for_key(),
                kind.save_password_key(),
                kind.unlock_with_key(),
                kind.use_key(),
                kind.unlock_password_title_key(),
                kind.no_passcode_error_key(),
            ] {
                let text = tr_string(key);
                assert!(text.contains(expected), "key {key} for {kind:?} should mention {expected}, got {text:?}");
            }
            let err = tr_args_string(kind.not_kept_error_key(), &[("status", &-25300)]);
            assert!(
                err.contains(expected) && err.contains("-25300"),
                "not_kept_error_key for {kind:?} should mention {expected} and status, got {err:?}"
            );
        }
    }
}
