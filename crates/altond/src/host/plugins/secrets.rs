//! Write-only plugin secrets vault backed by the host OS Keychain with a `0600` headless fallback.
//!
//! Secret values never appear in [`alton_proto::PluginSummary`] or cross `alton/2` back to UI
//! clients. Subprocess plugins can read a secret via `secrets.get` only when `"secrets"` is in
//! `inject` AND the requested key is listed in `permissions.secrets`.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

use anyhow::{Context, Result, bail};

const BACKEND_ENV: &str = "ALTON_PLUGIN_SECRETS_BACKEND";
const INDEX_FILE: &str = "index.json";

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
    format!("app.capyvibe.alton.plugin.{plugin_id}")
}

/// Manages configured secret metadata (`index.json`) and secret values in the OS Keychain
/// (with a `0600` local vault fallback for headless servers and automated tests).
pub(super) struct SecretVault {
    root: PathBuf,
    configured: Mutex<BTreeMap<String, BTreeSet<String>>>,
}

impl SecretVault {
    pub(super) fn open(plugins_root: &Path) -> Result<Self> {
        let root = plugins_root.join("secrets");
        ensure_private_dir(&root)?;
        let index_path = root.join(INDEX_FILE);
        let configured = std::fs::read_to_string(&index_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Ok(Self { root, configured: Mutex::new(configured) })
    }

    pub(super) fn is_configured(&self, plugin_id: &str, key: &str) -> bool {
        self.configured.lock().unwrap_or_else(|p| p.into_inner()).get(plugin_id).is_some_and(|keys| keys.contains(key))
    }

    pub(super) fn set(&self, plugin_id: &str, key: &str, value: Option<&str>) -> Result<()> {
        let key = key.trim();
        if !valid_secret_key(key) {
            bail!("Invalid plugin secret key `{key}`.");
        }
        let cleaned = value.map(str::trim).filter(|s| !s.is_empty());
        match cleaned {
            Some(secret) => {
                if use_file_backend_only(&self.root) || !os_keychain_set(plugin_id, key, secret) {
                    self.write_file_secret(plugin_id, key, Some(secret))?;
                } else {
                    // Remove any stale fallback copy if OS Keychain succeeded.
                    let _ = self.write_file_secret(plugin_id, key, None);
                }
                let mut guard = self.configured.lock().unwrap_or_else(|p| p.into_inner());
                guard.entry(plugin_id.to_owned()).or_default().insert(key.to_owned());
                self.save_index(&guard)?;
            }
            None => {
                if !use_file_backend_only(&self.root) {
                    let _ = os_keychain_delete(plugin_id, key);
                }
                let _ = self.write_file_secret(plugin_id, key, None);
                let mut guard = self.configured.lock().unwrap_or_else(|p| p.into_inner());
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

    pub(super) fn get(&self, plugin_id: &str, key: &str) -> Result<Option<String>> {
        let key = key.trim();
        if !valid_secret_key(key) {
            return Ok(None);
        }
        if !use_file_backend_only(&self.root)
            && let Some(val) = os_keychain_get(plugin_id, key)
        {
            return Ok(Some(val));
        }
        self.read_file_secret(plugin_id, key)
    }

    pub(super) fn forget_plugin(&self, plugin_id: &str) {
        let keys: Vec<String> =
            self.configured.lock().unwrap_or_else(|p| p.into_inner()).remove(plugin_id).into_iter().flatten().collect();
        if !use_file_backend_only(&self.root) {
            for key in &keys {
                let _ = os_keychain_delete(plugin_id, key);
            }
        }
        let _ = std::fs::remove_file(self.plugin_vault_path(plugin_id));
        let guard = self.configured.lock().unwrap_or_else(|p| p.into_inner());
        let _ = self.save_index(&guard);
    }

    fn plugin_vault_path(&self, plugin_id: &str) -> PathBuf {
        self.root.join(format!("{plugin_id}.vault.json"))
    }

    fn read_file_secret(&self, plugin_id: &str, key: &str) -> Result<Option<String>> {
        let path = self.plugin_vault_path(plugin_id);
        let Ok(raw) = std::fs::read_to_string(&path) else { return Ok(None) };
        let map: BTreeMap<String, String> = serde_json::from_str(&raw).unwrap_or_default();
        Ok(map.get(key).cloned().filter(|v| !v.is_empty()))
    }

    fn write_file_secret(&self, plugin_id: &str, key: &str, value: Option<&str>) -> Result<()> {
        ensure_private_dir(&self.root)?;
        let dst = self.plugin_vault_path(plugin_id);
        let mut map: BTreeMap<String, String> =
            std::fs::read_to_string(&dst).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        match value {
            Some(v) => {
                map.insert(key.to_owned(), v.to_owned());
            }
            None => {
                map.remove(key);
            }
        }
        if map.is_empty() {
            let _ = std::fs::remove_file(&dst);
            return Ok(());
        }
        let tmp = self.root.join(format!("{plugin_id}.vault.tmp.{}", std::process::id()));
        let text = serde_json::to_string(&map)?;
        write_private_file(&tmp, format!("{text}\n").as_bytes())?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }

    fn save_index(&self, map: &BTreeMap<String, BTreeSet<String>>) -> Result<()> {
        ensure_private_dir(&self.root)?;
        let dst = self.root.join(INDEX_FILE);
        let tmp = self.root.join(format!("index.json.tmp.{}", std::process::id()));
        let text = serde_json::to_string_pretty(map)?;
        write_private_file(&tmp, format!("{text}\n").as_bytes())?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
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
fn escape_security_arg(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(target_os = "macos")]
fn os_keychain_set(plugin_id: &str, key: &str, secret: &str) -> bool {
    if secret.contains('\n') || secret.contains('\r') {
        return false;
    }
    let service = service_name(plugin_id);
    // Feed command via `security -i` stdin so the secret value never appears in `ps` argv.
    let cmd_line = format!(
        "add-generic-password -U -s {} -a {} -w {}\n",
        escape_security_arg(&service),
        escape_security_arg(key),
        escape_security_arg(secret)
    );
    let Ok(mut child) = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(cmd_line.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

#[cfg(target_os = "macos")]
fn os_keychain_get(plugin_id: &str, key: &str) -> Option<String> {
    let service = service_name(plugin_id);
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", &service, "-a", key, "-w"])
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

#[cfg(target_os = "macos")]
fn os_keychain_delete(plugin_id: &str, key: &str) -> bool {
    let service = service_name(plugin_id);
    Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", &service, "-a", key])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn os_keychain_set(plugin_id: &str, key: &str, secret: &str) -> bool {
    let service = service_name(plugin_id);
    let label = format!("Alton plugin {plugin_id} ({key})");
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
    let service = service_name(plugin_id);
    Command::new("secret-tool")
        .args(["clear", "service", &service, "account", key])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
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
        let tmp = std::env::temp_dir().join(format!("alton-secrets-test-{}", std::process::id()));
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
}
