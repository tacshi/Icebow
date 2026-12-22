//! The push token APNs (iOS) or FCM (Android) reaches this phone by, which it gives each of its
//! hosts (`Call::Push`) so that they push their news here while Icebow sleeps, with the key they
//! seal what a notice says with: only Icebow's notice extension opens it, here.

#[cfg(target_os = "ios")]
pub(crate) use self::system::{ask, hear, tokens, verify_pushed_answers};
#[cfg(target_os = "android")]
pub(crate) use super::android::{ask_token as ask, tokens};

/// A device push token (APNs hex on iOS, FCM registration string on Android), whether an APNs
/// token is for Apple's sandbox, the 32-byte master sealing key in hex, and the push transport.
#[cfg(any(target_os = "ios", target_os = "android"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub value: String,
    pub sandbox: bool,
    pub key: Option<String>,
    pub kind: icebow_proto::PushKind,
}

#[cfg(target_os = "ios")]
mod system {
    use std::{
        path::PathBuf,
        sync::{Once, OnceLock},
    };

    use dispatch2::DispatchQueue;
    use nsh_platform_ios::{ApplicationEvent, on_application_event};
    use objc2::{
        MainThreadMarker, msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject},
    };
    use objc2_foundation::NSString;
    use objc2_ui_kit::UIApplication;
    use tokio::sync::watch;

    use super::Token;

    /// The group whose folder the app shares with its notice extension.
    const GROUP: &str = "group.dev.icebow.app";

    fn told() -> &'static watch::Sender<Option<Token>> {
        static TOLD: OnceLock<watch::Sender<Option<Token>>> = OnceLock::new();
        TOLD.get_or_init(|| watch::channel(None).0)
    }

    /// Listens for the token. UIKit tells the app only through what listened before it launched,
    /// so this runs where Icebow's UI set is made, which the runner does first.
    pub(crate) fn hear() {
        static HEARING: Once = Once::new();
        if MainThreadMarker::new().is_none() {
            return;
        }
        HEARING.call_once(|| {
            on_application_event(|event| match event {
                ApplicationEvent::RegisteredForRemoteNotifications { device_token, .. } => {
                    let value = hex(device_token);
                    told().send_replace(Some(Token {
                        value,
                        sandbox: sandbox(),
                        key: key(),
                        kind: icebow_proto::PushKind::Apns,
                    }));
                }
                ApplicationEvent::FailedToRegisterForRemoteNotifications { error, .. } => {
                    log::warn!("notices: this device has no push token: {error}");
                }
                _ => {}
            });
        });
    }

    /// Asks the system for the token, which comes to what [`hear`] set listening.
    pub(crate) fn ask() {
        DispatchQueue::main().exec_async(|| {
            if let Some(main) = MainThreadMarker::new() {
                UIApplication::sharedApplication(main).registerForRemoteNotifications();
            }
        });
    }

    /// The token once the system gave it, and any it gives after.
    pub(crate) fn tokens() -> watch::Receiver<Option<Token>> {
        told().subscribe()
    }

    /// The master key from which per-host sealing keys are derived, kept where the notice extension
    /// reads it (`CompleteUntilFirstUserAuthentication` so background pushes decrypt before unlock).
    fn key() -> Option<String> {
        let dir = shared()?;
        let kept = dir.join("notices.key");
        let key = super::read_or_create_master_key(&kept, || {
            let mut made = vec![0; 32];
            getrandom::fill(&mut made).ok()?;
            write_protected_atomic(&dir, &kept, &made)?;
            Some(made)
        })?;
        Some(hex(&key))
    }

    pub(crate) fn verify_pushed_answers(
        host: &icebow_proto::HostId,
        session: &icebow_proto::SessionId,
        answers: &icebow_proto::notice::Answers,
        verified: Option<&str>,
    ) -> bool {
        let (Some(master), Some(given)) = (key(), verified) else { return false };
        icebow_link::verify_push_action(&master, host, session, &answers.request, &answers.allow, &answers.deny, given)
    }

    fn write_protected_atomic(dir: &std::path::Path, target: &std::path::Path, data: &[u8]) -> Option<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = dir.join(format!(".notices.key.{}.tmp", std::process::id()));
        {
            use std::io::Write;
            let mut file =
                std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).ok()?;
            file.write_all(data).ok()?;
            file.sync_all().ok()?;
        }
        set_accessible_until_first_unlock(&tmp);
        std::fs::rename(&tmp, target).ok()?;
        set_accessible_until_first_unlock(target);
        Some(())
    }

    fn set_accessible_until_first_unlock(path: &std::path::Path) {
        let Some(manager_cls) = AnyClass::get(c"NSFileManager") else { return };
        let Some(dict_cls) = AnyClass::get(c"NSDictionary") else { return };
        let path_str = NSString::from_str(&path.to_string_lossy());
        let prot_key = NSString::from_str("NSFileProtectionKey");
        let prot_val = NSString::from_str("NSFileProtectionCompleteUntilFirstUserAuthentication");
        unsafe {
            let manager: Retained<AnyObject> = msg_send![manager_cls, defaultManager];
            let attrs: Retained<AnyObject> = msg_send![dict_cls, dictionaryWithObject: &*prot_val, forKey: &*prot_key];
            let mut err: *mut AnyObject = std::ptr::null_mut();
            let ok: objc2::runtime::Bool =
                msg_send![&*manager, setAttributes: &*attrs, ofItemAtPath: &*path_str, error: &mut err];
            if !ok.as_bool() {
                log::warn!("notices: could not set file protection on {}", path.display());
            }
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The folder the app shares with its notice extension.
    fn shared() -> Option<PathBuf> {
        let manager = AnyClass::get(c"NSFileManager")?;
        // SAFETY: documented methods of `NSFileManager` and `NSURL`.
        unsafe {
            let manager: Retained<AnyObject> = msg_send![manager, defaultManager];
            let group = NSString::from_str(GROUP);
            let folder: Option<Retained<AnyObject>> =
                msg_send![&*manager, containerURLForSecurityApplicationGroupIdentifier: &*group];
            let path: Option<Retained<NSString>> = msg_send![&*folder?, path];
            Some(PathBuf::from(path?.to_string()))
        }
    }

    /// Whether this build's token is one of Apple's sandbox: in the simulator, and in a build
    /// signed for development, whose profile grants that environment. One from the App Store has
    /// no profile.
    fn sandbox() -> bool {
        if std::env::var_os("SIMULATOR_UDID").is_some() {
            return true;
        }
        let profile = std::env::current_exe().ok().and_then(|program| {
            let bundle = program.parent()?.to_path_buf();
            std::fs::read(bundle.join("embedded.mobileprovision")).ok()
        });
        profile.is_some_and(|profile| super::grants_development(&profile))
    }
}

/// Reads an existing 32-byte `notices.key` or initializes one via `create_and_write` **only** when
/// `std::fs::read` fails with [`std::io::ErrorKind::NotFound`], never overwriting an existing key
/// on transient I/O or Before-First-Unlock permission errors.
#[cfg(any(target_os = "ios", target_os = "android", test))]
pub(super) fn read_or_create_master_key(
    kept: &std::path::Path,
    create_and_write: impl FnOnce() -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    match std::fs::read(kept) {
        Ok(key) if key.len() == 32 => Some(key),
        Ok(bad) => {
            log::warn!("notices: existing notices.key had unexpected length ({} bytes)", bad.len());
            None
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => create_and_write(),
        Err(why) => {
            log::warn!("notices: could not read notices.key: {why}");
            None
        }
    }
}

/// Whether a provisioning profile, as signed, grants the development environment of Apple's push
/// service.
#[cfg(any(target_os = "ios", test))]
fn grants_development(profile: &[u8]) -> bool {
    let text = String::from_utf8_lossy(profile);
    let Some(at) = text.find("<key>aps-environment</key>") else { return false };
    text[at..].split_once("<string>").is_some_and(|(_, value)| value.starts_with("development<"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_development_profile_grants_the_sandbox_and_a_distribution_one_does_not() {
        let signed = |environment: &str| {
            let mut profile = vec![0x30, 0x82, 0xff, 0x00];
            let plist = format!(
                "<?xml version=\"1.0\"?><plist><dict><key>Entitlements</key><dict>\n\t\t\
                 <key>aps-environment</key>\n\t\t<string>{environment}</string>\n\t</dict></dict></plist>"
            );
            profile.extend_from_slice(plist.as_bytes());
            profile
        };
        assert!(grants_development(&signed("development")));
        assert!(!grants_development(&signed("production")));
        assert!(!grants_development(b"<key>get-task-allow</key><true/>"));
    }

    #[test]
    fn master_key_is_created_only_when_not_found_and_never_overwritten_on_read_errors() {
        let dir = std::env::temp_dir().join(format!("icebow-notices-key-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let kept = dir.join("notices.key");

        // 1. Missing file (`NotFound`) invokes creator once.
        let initial = vec![0x42_u8; 32];
        let created = read_or_create_master_key(&kept, || {
            std::fs::write(&kept, &initial).unwrap();
            Some(initial.clone())
        });
        assert_eq!(created.as_deref(), Some(initial.as_slice()));

        // 2. Existing 32-byte key is returned directly without invoking creator.
        let second = read_or_create_master_key(&kept, || panic!("must not overwrite existing key"));
        assert_eq!(second.as_deref(), Some(initial.as_slice()));

        // 3. Transient / permission error (`PermissionDenied`) returns `None` without overwriting.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o000)).unwrap();
            let unreadable = read_or_create_master_key(&kept, || {
                panic!("must not generate/overwrite notices.key on PermissionDenied")
            });
            std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600)).unwrap();
            // When running as non-root, reading mode 000 fails with PermissionDenied -> None.
            if unreadable.is_none() {
                assert_eq!(std::fs::read(&kept).unwrap(), initial);
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
