//! Tailscale: what the system's own says of itself (`cli`), and built-in Tailscale, which is a `tsnet` node
//! that runs beside this program (`sidecar`) or, on a phone, within it (`ffi`). `dial` goes through either,
//! and `wire` makes a link of what comes of it.

mod cli;
mod config;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod control;
mod dial;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod dial_socket;
#[cfg(any(target_os = "ios", target_os = "android"))]
mod ffi;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod inbound;
#[cfg(any(target_os = "ios", target_os = "android"))]
mod node;
#[cfg(any(test, target_os = "ios", target_os = "android"))]
mod nudge;
mod raw;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod sidecar;
#[cfg(any(all(test, unix), target_os = "ios", target_os = "android"))]
mod signals;
mod standing;
mod stream;
pub(crate) mod wire;

pub use cli::{ICEBOW_TSNET_PORT, default_tsnet_hostname, detect, merge_endpoint_ips};
pub(crate) use cli::{is_fake_tun_ip, magic_dns_entry, on_tailnet, parse_magic_dns, parse_tsnet_entry, tsnet_entry};
pub use config::{apply_login_config, clear_config_on_logout, load_config, save_config};
pub(crate) use dial::dial_tsnet_target;
#[cfg(test)]
pub(crate) use dial::test_mock;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use dial_socket::dial_via_sidecar;
#[cfg(any(target_os = "ios", target_os = "android"))]
use ffi::dial_via_sidecar;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use ffi::nudge_on_dial_failure;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub use ffi::{TsnetSupervisor, find_tsnet_binary, is_tsnet_available};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) use sidecar::nudge_on_dial_failure;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use sidecar::{TsnetSupervisor, find_tsnet_binary, is_tsnet_available};
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use signals::ensure_sigchld_on_altstack;
pub use stream::{AsyncByteStream, BoxStream};

pub fn random_hex_32() -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| anyhow::anyhow!("OS CSPRNG failed: {err}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
