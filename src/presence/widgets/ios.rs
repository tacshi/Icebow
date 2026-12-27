use std::{
    ffi::{c_char, c_int, c_void},
    path::PathBuf,
    sync::OnceLock,
};

use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::NSString;

use super::QuotaSnapshot;

const GROUP: &str = "group.dev.icebow.app";
const FILE: &str = "quota.json";

fn shared_folder() -> Option<PathBuf> {
    let manager = AnyClass::get(c"NSFileManager")?;
    unsafe {
        let manager: Retained<AnyObject> = msg_send![manager, defaultManager];
        let group = NSString::from_str(GROUP);
        let folder: Option<Retained<AnyObject>> =
            msg_send![&*manager, containerURLForSecurityApplicationGroupIdentifier: &*group];
        let path: Option<Retained<NSString>> = msg_send![&*folder?, path];
        Some(PathBuf::from(path?.to_string()))
    }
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
        let _: objc2::runtime::Bool =
            msg_send![&*manager, setAttributes: &*attrs, ofItemAtPath: &*path_str, error: &mut err];
    }
}

pub(super) fn write_snapshot(snapshot: &QuotaSnapshot) {
    objc2::rc::autoreleasepool(|_| {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let Some(folder) = shared_folder() else { return };
        let Ok(bytes) = serde_json::to_vec(snapshot) else { return };
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = folder.join(format!("quota.json.{}.{seq}.tmp", std::process::id()));
        let dest = folder.join(FILE);
        if std::fs::write(&tmp, &bytes).is_ok() {
            set_accessible_until_first_unlock(&tmp);
            if std::fs::rename(&tmp, &dest).is_ok() {
                set_accessible_until_first_unlock(&dest);
                reload_widgets();
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    });
}

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_LAZY: c_int = 0x1;

/// Asks WidgetKit to redraw the quota widgets now, through the Swift framework
/// scripts/ios-widgets.sh puts in the app. An app built without it skips this.
fn reload_widgets() {
    static RELOAD: OnceLock<Option<extern "C" fn()>> = OnceLock::new();
    let reload = RELOAD.get_or_init(|| unsafe {
        let framework =
            dlopen(c"@executable_path/Frameworks/IcebowWidgetReload.framework/IcebowWidgetReload".as_ptr(), RTLD_LAZY);
        if framework.is_null() {
            return None;
        }
        let symbol = dlsym(framework, c"icebow_reload_widgets".as_ptr());
        (!symbol.is_null()).then(|| std::mem::transmute::<*mut c_void, extern "C" fn()>(symbol))
    });
    if let Some(reload) = reload {
        reload();
    }
}
