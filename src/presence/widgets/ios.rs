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

const GROUP: &str = "group.app.capyvibe.gannet";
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

pub(super) fn write_snapshot(snapshot: &QuotaSnapshot) {
    let Some(folder) = shared_folder() else { return };
    let Ok(bytes) = serde_json::to_vec(snapshot) else { return };
    let tmp = folder.join("quota.json.tmp");
    let dest = folder.join(FILE);
    if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &dest).is_ok() {
        reload_widgets();
    }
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
            dlopen(c"@executable_path/Frameworks/GannetWidgetReload.framework/GannetWidgetReload".as_ptr(), RTLD_LAZY);
        if framework.is_null() {
            return None;
        }
        let symbol = dlsym(framework, c"gannet_reload_widgets".as_ptr());
        (!symbol.is_null()).then(|| std::mem::transmute::<*mut c_void, extern "C" fn()>(symbol))
    });
    if let Some(reload) = reload {
        reload();
    }
}
