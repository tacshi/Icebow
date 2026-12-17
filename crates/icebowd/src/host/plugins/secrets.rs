//! Write-only plugin secrets vault backed by the host OS Keychain with a `0600` headless fallback.
//!
//! Secret values never appear in [`icebow_proto::PluginSummary`] or cross `icebow/2` back to UI
//! clients. Subprocess plugins can read a secret via `secrets.get` only when `"secrets"` is in
//! `inject` AND the requested key is listed in `permissions.secrets`.
//!
//! On macOS, Keychain items are written directly by `icebowd` via `Security.framework` (`SecItemAdd`
//! / `SecItemCopyMatching` with `kSecUseAuthenticationUIFail`), so `/usr/bin/security` is never in
//! the item's trusted-application ACL, and plugin sandboxes additionally block `/usr/bin/security`
//! and Keychain/Secret-Service IPC.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, bail};

const BACKEND_ENV: &str = "ICEBOW_PLUGIN_SECRETS_BACKEND";
const INDEX_FILE: &str = "index.json";
static VAULT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) fn valid_secret_key(key: &str) -> bool {
    let bytes = key.trim().as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 96
        && !bytes[0].is_ascii_digit()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn use_file_backend_only(root: &Path) -> bool {
    if cfg!(test) {
        return true;
    }
    if std::env::var(BACKEND_ENV)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "file" | "local" | "test"))
    {
        return true;
    }
    let tmp = std::env::temp_dir();
    let canon_tmp = std::fs::canonicalize(&tmp).unwrap_or(tmp);
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    canon_root.starts_with(&canon_tmp)
}

fn service_name(plugin_id: &str) -> String {
    format!("dev.icebow.app.plugin.{plugin_id}")
}

pub(super) type DirSealer = fn(&Path) -> Result<()>;

/// Manages configured secret metadata (`index.json`) and secret values in the OS Keychain
/// (with a `0600` local vault fallback inside `<ICEBOW_HOME>/plugins/secrets`, masked from all plugins).
pub(crate) struct SecretVault {
    root: PathBuf,
    sealer: Option<DirSealer>,
    configured: Mutex<BTreeMap<String, BTreeSet<String>>>,
    /// Ephemeral tokens (such as short-lived OAuth access tokens returned via `auth.get_token`)
    /// tracked in memory solely for stderr / `host.log` redaction.
    ephemeral_scrub: Mutex<BTreeMap<String, BTreeSet<String>>>,
}

impl SecretVault {
    #[cfg(test)]
    pub(super) fn open(plugins_root: &Path) -> Result<Self> {
        Self::open_with_sealer(plugins_root, None)
    }

    pub(crate) fn open_with_sealer(plugins_root: &Path, sealer: Option<DirSealer>) -> Result<Self> {
        let root = plugins_root.join("secrets");
        ensure_private_dir(&root, sealer)?;
        let index_path = root.join(INDEX_FILE);
        let configured = std::fs::read_to_string(&index_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Ok(Self {
            root,
            sealer,
            configured: Mutex::new(configured),
            ephemeral_scrub: Mutex::new(BTreeMap::new()),
        })
    }

    pub(crate) fn is_configured(&self, plugin_id: &str, key: &str) -> bool {
        self.configured.lock().unwrap_or_else(|p| p.into_inner()).get(plugin_id).is_some_and(|keys| keys.contains(key))
    }

    pub(super) fn has_any_for_plugin(&self, plugin_id: &str) -> bool {
        self.configured.lock().unwrap_or_else(|p| p.into_inner()).get(plugin_id).is_some_and(|keys| !keys.is_empty())
    }

    /// Registers a short-lived runtime token (e.g. an OAuth access token issued via `auth.get_token`)
    /// so `scrub_secret_values` automatically redacts it from plugin stderr and `host.log`.
    pub(crate) fn register_ephemeral_scrub_value(&self, plugin_id: &str, value: &str) {
        let trimmed = value.trim();
        if trimmed.len() < 6 {
            return;
        }
        let mut guard = self.ephemeral_scrub.lock().unwrap_or_else(|p| p.into_inner());
        let set = guard.entry(plugin_id.to_owned()).or_default();
        if set.len() >= 16 {
            if let Some(oldest) = set.iter().next().cloned() {
                set.remove(&oldest);
            }
        }
        set.insert(trimmed.to_owned());
    }

    pub(super) fn configured_values_for_scrubbing(&self, plugin_id: &str) -> Vec<String> {
        let keys: Vec<String> = self
            .configured
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plugin_id)
            .cloned()
            .into_iter()
            .flatten()
            .collect();
        let mut out: Vec<String> = keys
            .into_iter()
            .filter_map(|k| self.get(plugin_id, &k).ok().flatten())
            .filter(|v| v.len() >= 6)
            .collect();
        if let Some(ephemeral) = self.ephemeral_scrub.lock().unwrap_or_else(|p| p.into_inner()).get(plugin_id) {
            for val in ephemeral {
                if !out.contains(val) {
                    out.push(val.clone());
                }
            }
        }
        out
    }

    pub(crate) fn set(&self, plugin_id: &str, key: &str, value: Option<&str>) -> Result<()> {
        let key = key.trim();
        if !valid_secret_key(key) {
            bail!("Invalid plugin secret key `{key}`.");
        }
        let cleaned = value.map(str::trim).filter(|s| !s.is_empty());
        let mut guard = self.configured.lock().unwrap_or_else(|p| p.into_inner());
        match cleaned {
            Some(secret) => {
                if use_file_backend_only(&self.root) || !os_keychain_set(plugin_id, key, secret) {
                    self.write_file_secret(plugin_id, key, Some(secret))?;
                } else {
                    let _ = self.write_file_secret(plugin_id, key, None);
                }
                guard.entry(plugin_id.to_owned()).or_default().insert(key.to_owned());
                self.save_index(&guard)?;
            }
            None => {
                if !use_file_backend_only(&self.root) {
                    let _ = os_keychain_delete(plugin_id, key);
                }
                let _ = self.write_file_secret(plugin_id, key, None);
                if let Some(set) = guard.get_mut(plugin_id) {
                    set.remove(key);
                    if set.is_empty() {
                        guard.remove(plugin_id);
                    }
                }
                self.save_index(&guard)?;
            }
        }
        Ok(())
    }

    pub(crate) fn get(&self, plugin_id: &str, key: &str) -> Result<Option<String>> {
        let key = key.trim();
        if !valid_secret_key(key) {
            return Ok(None);
        }
        let _guard = self.configured.lock().unwrap_or_else(|p| p.into_inner());
        if !use_file_backend_only(&self.root)
            && let Some(val) = os_keychain_get(plugin_id, key)
        {
            return Ok(Some(val));
        }
        self.read_file_secret(plugin_id, key)
    }

    pub(super) fn forget_plugin(&self, plugin_id: &str) {
        let mut guard = self.configured.lock().unwrap_or_else(|p| p.into_inner());
        let keys: Vec<String> = guard.remove(plugin_id).into_iter().flatten().collect();
        if !use_file_backend_only(&self.root) {
            for key in &keys {
                let _ = os_keychain_delete(plugin_id, key);
            }
        }
        self.ephemeral_scrub.lock().unwrap_or_else(|p| p.into_inner()).remove(plugin_id);
        let _ = std::fs::remove_file(self.plugin_vault_path(plugin_id));
        let _ = self.save_index(&guard);
    }

    fn plugin_vault_path(&self, plugin_id: &str) -> PathBuf {
        self.root.join(format!("{plugin_id}.vault.json"))
    }

    fn read_file_secret(&self, plugin_id: &str, key: &str) -> Result<Option<String>> {
        let path = self.plugin_vault_path(plugin_id);
        let Ok(raw) = std::fs::read_to_string(&path) else { return Ok(None) };
        let map: BTreeMap<String, String> = serde_json::from_str(&raw).unwrap_or_default();
        let Some(stored) = map.get(key).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        #[cfg(target_os = "windows")]
        if let Some(hex_cipher) = stored.strip_prefix("dpapi:") {
            return Ok(windows_dpapi::decrypt(&service_name(plugin_id), key, hex_cipher));
        }
        Ok(Some(stored.clone()))
    }

    fn write_file_secret(&self, plugin_id: &str, key: &str, value: Option<&str>) -> Result<()> {
        ensure_private_dir(&self.root, self.sealer)?;
        let dst = self.plugin_vault_path(plugin_id);
        let mut map: BTreeMap<String, String> =
            std::fs::read_to_string(&dst).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        match value {
            Some(v) => {
                #[cfg(target_os = "windows")]
                let encoded = windows_dpapi::encrypt(&service_name(plugin_id), key, v)
                    .map(|hex_cipher| format!("dpapi:{hex_cipher}"))
                    .unwrap_or_else(|| v.to_owned());
                #[cfg(not(target_os = "windows"))]
                let encoded = v.to_owned();
                map.insert(key.to_owned(), encoded);
            }
            None => {
                map.remove(key);
            }
        }
        if map.is_empty() {
            let _ = std::fs::remove_file(&dst);
            return Ok(());
        }
        let seq = VAULT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.root.join(format!("{plugin_id}.vault.tmp.{}.{seq}", std::process::id()));
        let text = serde_json::to_string(&map)?;
        write_private_file(&tmp, format!("{text}\n").as_bytes())?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }

    fn save_index(&self, map: &BTreeMap<String, BTreeSet<String>>) -> Result<()> {
        ensure_private_dir(&self.root, self.sealer)?;
        let dst = self.root.join(INDEX_FILE);
        let seq = VAULT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.root.join(format!("index.json.tmp.{}.{seq}", std::process::id()));
        let text = serde_json::to_string_pretty(map)?;
        write_private_file(&tmp, format!("{text}\n").as_bytes())?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }
}

fn ensure_private_dir(dir: &Path, sealer: Option<DirSealer>) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    if let Some(seal) = sealer {
        let _ = seal(dir);
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("could not open {}", path.display()))?;
        file.write_all(bytes)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).with_context(|| format!("could not write {}", path.display()))?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos_keychain {
    use std::{
        ffi::{CString, c_char, c_void},
        ptr::NonNull,
    };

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
        static kSecValueData: Ref;
        static kSecReturnData: Ref;
        static kSecMatchLimit: Ref;
        static kSecMatchLimitOne: Ref;
        static kSecUseAuthenticationUI: Ref;
        static kSecUseAuthenticationUIFail: Ref;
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
    const ERR_SEC_SUCCESS: i32 = 0;
    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    pub(super) struct Owned(NonNull<c_void>);

    impl Owned {
        pub(super) fn new(object: Ref) -> Option<Self> {
            NonNull::new(object.cast_mut()).map(Self)
        }

        fn as_ptr(&self) -> Ref {
            self.0.as_ptr().cast_const()
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { CFRelease(self.as_ptr()) }
        }
    }

    fn cf_string(text: &str) -> Option<Owned> {
        let cstr = CString::new(text).ok()?;
        Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), UTF8) })
    }

    fn cf_data(bytes: &[u8]) -> Option<Owned> {
        let len = isize::try_from(bytes.len()).ok()?;
        Owned::new(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), len) })
    }

    fn cf_dict(pairs: &[(Ref, Ref)]) -> Option<Owned> {
        let (keys, values): (Vec<Ref>, Vec<Ref>) = pairs.iter().copied().unzip();
        let count = isize::try_from(pairs.len()).ok()?;
        Owned::new(unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                count,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        })
    }

    pub(super) fn set(service: &str, account: &str, secret: &str) -> bool {
        let (Some(svc), Some(acc), Some(val)) = (cf_string(service), cf_string(account), cf_data(secret.as_bytes()))
        else {
            return false;
        };
        let del_query = unsafe {
            cf_dict(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, svc.as_ptr()),
                (kSecAttrAccount, acc.as_ptr()),
            ])
        };
        if let Some(q) = del_query {
            unsafe {
                let _ = SecItemDelete(q.as_ptr());
            }
        }
        let Some(attrs) = (unsafe {
            cf_dict(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, svc.as_ptr()),
                (kSecAttrAccount, acc.as_ptr()),
                (kSecValueData, val.as_ptr()),
            ])
        }) else {
            return false;
        };
        let status = unsafe { SecItemAdd(attrs.as_ptr(), std::ptr::null_mut()) };
        status == ERR_SEC_SUCCESS
    }

    pub(super) fn get(service: &str, account: &str) -> Option<String> {
        let (Some(svc), Some(acc)) = (cf_string(service), cf_string(account)) else {
            return None;
        };
        let query = unsafe {
            cf_dict(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, svc.as_ptr()),
                (kSecAttrAccount, acc.as_ptr()),
                (kSecReturnData, kCFBooleanTrue),
                (kSecMatchLimit, kSecMatchLimitOne),
                (kSecUseAuthenticationUI, kSecUseAuthenticationUIFail),
            ])
        }?;
        let mut found: Ref = std::ptr::null();
        let status = unsafe { SecItemCopyMatching(query.as_ptr(), &mut found) };
        if status != ERR_SEC_SUCCESS {
            return None;
        }
        let data = Owned::new(found)?;
        let len = usize::try_from(unsafe { CFDataGetLength(data.as_ptr()) }).ok()?;
        let ptr = unsafe { CFDataGetBytePtr(data.as_ptr()) };
        if ptr.is_null() || len == 0 {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let text = std::str::from_utf8(slice).ok()?.trim_end_matches(['\r', '\n']).to_owned();
        (!text.is_empty()).then_some(text)
    }

    pub(super) fn delete(service: &str, account: &str) -> bool {
        let (Some(svc), Some(acc)) = (cf_string(service), cf_string(account)) else {
            return false;
        };
        let Some(query) = (unsafe {
            cf_dict(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, svc.as_ptr()),
                (kSecAttrAccount, acc.as_ptr()),
            ])
        }) else {
            return false;
        };
        let status = unsafe { SecItemDelete(query.as_ptr()) };
        status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND
    }
}

#[cfg(target_os = "macos")]
fn os_keychain_set(plugin_id: &str, key: &str, secret: &str) -> bool {
    macos_keychain::set(&service_name(plugin_id), key, secret)
}

#[cfg(target_os = "macos")]
fn os_keychain_get(plugin_id: &str, key: &str) -> Option<String> {
    macos_keychain::get(&service_name(plugin_id), key)
}

#[cfg(target_os = "macos")]
fn os_keychain_delete(plugin_id: &str, key: &str) -> bool {
    macos_keychain::delete(&service_name(plugin_id), key)
}

#[cfg(target_os = "linux")]
fn os_keychain_set(plugin_id: &str, key: &str, secret: &str) -> bool {
    use std::process::{Command, Stdio};
    let service = service_name(plugin_id);
    let label = format!("Icebow plugin {plugin_id} ({key})");
    let Ok(mut child) = Command::new("secret-tool")
        .args(["store", "--label", &label, "service", &service, "account", key])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(secret.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn os_keychain_get(plugin_id: &str, key: &str) -> Option<String> {
    use std::process::{Command, Stdio};
    let service = service_name(plugin_id);
    let out = Command::new("secret-tool")
        .args(["lookup", "service", &service, "account", key])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim_end_matches(['\r', '\n']).to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(target_os = "linux")]
fn os_keychain_delete(plugin_id: &str, key: &str) -> bool {
    use std::process::{Command, Stdio};
    let service = service_name(plugin_id);
    Command::new("secret-tool")
        .args(["clear", "service", &service, "account", key])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "windows")]
mod windows_dpapi {
    use std::{ffi::c_void, fmt::Write as _, ptr};

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            data_descr: *const u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt_struct: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            data_in: *const DataBlob,
            data_descr: *mut *mut u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt_struct: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    pub(super) fn encrypt(service: &str, account: &str, secret: &str) -> Option<String> {
        let mut input = secret.as_bytes().to_vec();
        let mut entropy = format!("{service}:{account}").into_bytes();
        let in_blob = DataBlob { cb_data: u32::try_from(input.len()).ok()?, pb_data: input.as_mut_ptr() };
        let ent_blob = DataBlob { cb_data: u32::try_from(entropy.len()).ok()?, pb_data: entropy.as_mut_ptr() };
        let mut out_blob = DataBlob { cb_data: 0, pb_data: ptr::null_mut() };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                &ent_blob,
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let mut hex = String::with_capacity(slice.len() * 2);
        for b in slice {
            let _ = write!(hex, "{b:02x}");
        }
        unsafe {
            let _ = LocalFree(out_blob.pb_data.cast());
        }
        Some(hex)
    }

    pub(super) fn decrypt(service: &str, account: &str, hex_cipher: &str) -> Option<String> {
        if hex_cipher.is_empty() || !hex_cipher.len().is_multiple_of(2) {
            return None;
        }
        let mut cipher = Vec::with_capacity(hex_cipher.len() / 2);
        for i in (0..hex_cipher.len()).step_by(2) {
            cipher.push(u8::from_str_radix(hex_cipher.get(i..i + 2)?, 16).ok()?);
        }
        let mut entropy = format!("{service}:{account}").into_bytes();
        let in_blob = DataBlob { cb_data: u32::try_from(cipher.len()).ok()?, pb_data: cipher.as_mut_ptr() };
        let ent_blob = DataBlob { cb_data: u32::try_from(entropy.len()).ok()?, pb_data: entropy.as_mut_ptr() };
        let mut out_blob = DataBlob { cb_data: 0, pb_data: ptr::null_mut() };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                &ent_blob,
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let plain = String::from_utf8(slice.to_vec()).ok();
        unsafe {
            let _ = LocalFree(out_blob.pb_data.cast());
        }
        plain.filter(|s| !s.is_empty())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn os_keychain_set(_plugin_id: &str, _key: &str, _secret: &str) -> bool {
    false
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn os_keychain_get(_plugin_id: &str, _key: &str) -> Option<String> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn os_keychain_delete(_plugin_id: &str, _key: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_vault_persists_with_0600_permissions_and_tracks_configured_keys() {
        let tmp = std::env::temp_dir().join(format!("icebow-secrets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let vault = SecretVault::open(&tmp).unwrap();
        vault.write_file_secret("linear", "LINEAR_API_KEY", Some("lin_api_secret_123")).unwrap();
        {
            let mut g = vault.configured.lock().unwrap();
            g.entry("linear".into()).or_default().insert("LINEAR_API_KEY".into());
            vault.save_index(&g).unwrap();
        }
        assert!(vault.is_configured("linear", "LINEAR_API_KEY"));
        assert_eq!(vault.read_file_secret("linear", "LINEAR_API_KEY").unwrap().as_deref(), Some("lin_api_secret_123"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(vault.plugin_vault_path("linear")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "secret fallback file must be 0600");
        }

        vault.forget_plugin("linear");
        assert!(!vault.is_configured("linear", "LINEAR_API_KEY"));
        assert!(vault.read_file_secret("linear", "LINEAR_API_KEY").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_missing_item_does_not_release_null() {
        assert!(macos_keychain::Owned::new(std::ptr::null()).is_none());
        let missing = macos_keychain::get("dev.icebow.app.plugin.nonexistent-test", "MISSING_KEY");
        assert!(missing.is_none());
    }
}
