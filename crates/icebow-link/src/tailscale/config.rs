//! How built-in Tailscale is set up, as kept in `<ICEBOW_HOME>/tsnet`.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Result;

use crate::{TsnetConfig, private};

/// Gives the environment that Icebow's outbound proxy calls for: what to set, and what to remove.
pub(crate) type ProxyEnvProvider = Arc<dyn Fn() -> (Vec<(&'static str, String)>, Vec<&'static str>) + Send + Sync>;

pub(super) fn tsnet_dir(root_home: &Path) -> PathBuf {
    root_home.join("tsnet")
}

fn state_dir(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("state")
}

/// Where the node keeps who it is, which is made if it is not there.
pub(super) fn make_state_dir(root_home: &Path) -> Result<String> {
    let state = state_dir(root_home);
    private::make_folder(&state)?;
    Ok(state.to_string_lossy().into_owned())
}

/// Forgets who the node was.
pub(super) fn remove_state(root_home: &Path) {
    let _ = std::fs::remove_dir_all(state_dir(root_home));
}

fn config_path(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("config.json")
}

pub fn load_config(root_home: &Path) -> TsnetConfig {
    std::fs::read(config_path(root_home)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save_config(root_home: &Path, cfg: &TsnetConfig) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(cfg)?;
    private::write(&config_path(root_home), &bytes)
}

/// Applies a [`icebow_proto::TailscaleLoginRequest`] to `<root_home>/tsnet/config.json`, validating
/// `control_url` and `hostname` (treating `Some("")` as an explicit clear to default), persisting
/// the updated config without ever writing `auth_key` to disk, and returning `(cfg, auth_key)`.
pub fn apply_login_config(
    root_home: &Path,
    req: &icebow_proto::TailscaleLoginRequest,
) -> Result<(TsnetConfig, Option<String>)> {
    let mut cfg = load_config(root_home);
    cfg.enabled = true;
    if let Some(url) = req.control_url.as_deref() {
        cfg.control_url = TsnetConfig::checked_control_url(url)?;
    }
    if let Some(host) = req.hostname.as_deref() {
        cfg.hostname = TsnetConfig::checked_hostname(host)?;
    }
    save_config(root_home, &cfg)?;
    let auth_key = req.auth_key.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
    Ok((cfg, auth_key))
}

/// Resets persisted built-in Tailscale config on logout so stale custom `control_url`/`hostname`
/// values do not linger across fresh sign-ins.
pub fn clear_config_on_logout(root_home: &Path) -> Result<()> {
    save_config(root_home, &TsnetConfig::default())
}
