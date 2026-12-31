use crate::i18n::{tr_args_string, tr_string};

use std::ffi::{c_char, c_void};

#[cfg(not(test))]
pub(super) fn biometry_type() -> isize {
    use objc2::{
        msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Bool},
    };

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {
        #[link_name = "OBJC_CLASS_$_LAContext"]
        static LA_CONTEXT: AnyClass;
    }
    const BIOMETRICS: isize = 1; // LAPolicyDeviceOwnerAuthenticationWithBiometrics
    // canEvaluatePolicy populates biometryType even when authentication is unavailable.
    // It doesn't prompt or check the user's identity.
    unsafe {
        let context: Retained<AnyObject> = msg_send![&LA_CONTEXT, new];
        let _: Bool = msg_send![&context, canEvaluatePolicy: BIOMETRICS, error: std::ptr::null_mut::<*mut AnyObject>()];
        msg_send![&context, biometryType]
    }
}

type Ref = *const c_void;

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: Ref;
    static kSecClassGenericPassword: Ref;
    static kSecAttrService: Ref;
    static kSecAttrAccount: Ref;
    static kSecAttrAccessControl: Ref;
    static kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly: Ref;
    static kSecValueData: Ref;
    static kSecReturnData: Ref;
    static kSecReturnAttributes: Ref;
    static kSecMatchLimit: Ref;
    static kSecMatchLimitOne: Ref;
    static kSecUseOperationPrompt: Ref;
    static kSecUseAuthenticationUI: Ref;
    static kSecUseAuthenticationUIFail: Ref;
    fn SecAccessControlCreateWithFlags(allocator: Ref, protection: Ref, flags: usize, error: *mut Ref) -> Ref;
    fn SecItemAdd(attributes: Ref, result: *mut Ref) -> i32;
    fn SecItemCopyMatching(query: Ref, result: *mut Ref) -> i32;
    fn SecItemDelete(query: Ref) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    fn CFRelease(object: Ref);
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> Ref;
}

const UTF8: u32 = 0x0800_0100;
const BIOMETRY_CURRENT_SET: usize = 1 << 3;
const FOUND: i32 = 0;
const NOT_FOUND: i32 = -25300;
/// It is there, and takes the person's face to read.
const ASKS_THEM: i32 = -25308;
const NOT_THEM: [i32; 2] = [-128, -25293];

const SERVICE: &str = "dev.icebow.app.unlock";

struct Owned(Ref);

impl Owned {
    fn new(object: Ref) -> Option<Owned> {
        (!object.is_null()).then(|| Owned(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

fn string(text: &str) -> Option<Owned> {
    let text = std::ffi::CString::new(text).ok()?;
    Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
}

fn dictionary(pairs: &[(Ref, Ref)]) -> Option<Owned> {
    let (keys, values): (Vec<Ref>, Vec<Ref>) = pairs.iter().copied().unzip();
    Owned::new(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as isize,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    })
}

fn query(account: &Owned, service: &Owned, more: &[(Ref, Ref)]) -> Option<Owned> {
    let mut pairs = unsafe {
        vec![(kSecClass, kSecClassGenericPassword), (kSecAttrService, service.0), (kSecAttrAccount, account.0)]
    };
    pairs.extend_from_slice(more);
    dictionary(&pairs)
}

fn names(host: &str) -> Option<(Owned, Owned)> {
    Some((string(host)?, string(SERVICE)?))
}

/// Whether a password is kept, found out without asking for the person's face.
pub(super) fn kept(host: &str) -> bool {
    let Some((account, service)) = names(host) else { return false };
    let more = unsafe {
        [
            (kSecReturnAttributes, kCFBooleanTrue),
            (kSecMatchLimit, kSecMatchLimitOne),
            (kSecUseAuthenticationUI, kSecUseAuthenticationUIFail),
        ]
    };
    let Some(asked) = query(&account, &service, &more) else { return false };
    let mut found: Ref = std::ptr::null();
    let status = unsafe { SecItemCopyMatching(asked.0, &mut found) };
    drop(Owned::new(found));
    matches!(status, FOUND | ASKS_THEM)
}

pub(super) fn keep(host: &str, password: &str) -> Result<(), String> {
    let (account, service) =
        names(host).ok_or_else(|| tr_string("app.unlock.that_computer_has_no_name_to_keep_it_und"))?;
    let mut error: Ref = std::ptr::null();
    let access = Owned::new(unsafe {
        SecAccessControlCreateWithFlags(
            std::ptr::null(),
            kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly,
            BIOMETRY_CURRENT_SET,
            &mut error,
        )
    });
    drop(Owned::new(error));
    let kind = super::biometry_kind();
    let access = access.ok_or_else(|| tr_string(kind.no_passcode_error_key()))?;
    let data = Owned::new(unsafe { CFDataCreate(std::ptr::null(), password.as_ptr(), password.len() as isize) })
        .ok_or_else(|| tr_string("app.unlock.the_password_could_not_be_kept"))?;
    let more = unsafe { [(kSecValueData, data.0), (kSecAttrAccessControl, access.0)] };
    let item =
        query(&account, &service, &more).ok_or_else(|| tr_string("app.unlock.the_password_could_not_be_kept"))?;
    forget(host);
    match unsafe { SecItemAdd(item.0, std::ptr::null_mut()) } {
        FOUND => Ok(()),
        status => Err(tr_args_string(kind.not_kept_error_key(), &[("status", &status)])),
    }
}

pub(super) fn recall(host: &str, reason: &str) -> Result<Option<String>, String> {
    let (account, service) =
        names(host).ok_or_else(|| tr_string("app.unlock.that_computer_has_no_name_it_was_kept_un"))?;
    let reason = string(reason).ok_or_else(|| tr_string("app.unlock.the_password_could_not_be_read"))?;
    let more = unsafe {
        [(kSecReturnData, kCFBooleanTrue), (kSecMatchLimit, kSecMatchLimitOne), (kSecUseOperationPrompt, reason.0)]
    };
    let asked =
        query(&account, &service, &more).ok_or_else(|| tr_string("app.unlock.the_password_could_not_be_read"))?;
    let mut found: Ref = std::ptr::null();
    let status = unsafe { SecItemCopyMatching(asked.0, &mut found) };
    let found = Owned::new(found);
    match (status, found) {
        (FOUND, Some(data)) => {
            let len = unsafe { CFDataGetLength(data.0) };
            let ptr = unsafe { CFDataGetBytePtr(data.0) };
            if len <= 0 || ptr.is_null() {
                return Ok(Some(String::new()));
            }
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            Ok(Some(String::from_utf8_lossy(bytes).into_owned()))
        }
        (NOT_FOUND, _) => Ok(None),
        (status, _) if NOT_THEM.contains(&status) => Ok(None),
        (status, _) => Err(tr_args_string("app.unlock.the_password_could_not_be_read_status", &[("status", &status)])),
    }
}

pub(super) fn forget(host: &str) {
    let Some((account, service)) = names(host) else { return };
    let Some(asked) = query(&account, &service, &[]) else { return };
    unsafe { SecItemDelete(asked.0) };
}
