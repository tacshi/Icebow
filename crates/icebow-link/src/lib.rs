//! How a device reaches its host. Everything but a browser dials it over the carriers here; a page in
//! a browser has only the WebSocket of the host it came from, and `web` stands in for the rest.

#[cfg(not(target_arch = "wasm32"))]
mod bridge;
#[cfg(not(target_arch = "wasm32"))]
mod carrier;
#[cfg(not(target_arch = "wasm32"))]
mod conn;
#[cfg(not(target_arch = "wasm32"))]
mod dial;
#[cfg(not(target_arch = "wasm32"))]
mod doors;
#[cfg(not(target_arch = "wasm32"))]
mod kept;
#[cfg(not(target_arch = "wasm32"))]
mod listen;
#[cfg(not(target_arch = "wasm32"))]
mod local;
#[cfg(not(target_arch = "wasm32"))]
mod nearby;
#[cfg(not(target_arch = "wasm32"))]
mod pairing;
#[cfg(not(target_arch = "wasm32"))]
mod proxy;
#[cfg(not(target_arch = "wasm32"))]
mod relays;
#[cfg(not(target_arch = "wasm32"))]
mod tailscale;
mod terms;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
pub use carrier::{Hears, Local, Says, probe_relay, probe_relay_async, valid_host};
#[cfg(not(target_arch = "wasm32"))]
pub use dial::{DialCancel, Line, dial, dial_until, dial_via_local_daemon};
#[cfg(not(target_arch = "wasm32"))]
pub use doors::{Doors, Way, probe_local, probe_local_async};
#[cfg(not(target_arch = "wasm32"))]
pub use kept::{
    awaiting_vouch, device_of, host_name, host_of, keep_host_name, keep_pending_vouch, keep_reach, keep_screen,
    own_host, pair_with, paired, reach_of, screen_of, unpair,
};
#[cfg(not(target_arch = "wasm32"))]
pub use listen::{Gate, Linked, Listening, Reached, listen, listen_with_tsnet};
#[cfg(not(target_arch = "wasm32"))]
pub use local::{
    LocalDoor, LocalHostState, LocalLock, home, machine_name, open_locally, open_locally_locked, other, others,
    own_program, probe_local_host, reach_locally,
};
#[cfg(not(target_arch = "wasm32"))]
pub use nearby::ask_leave_to_look;
#[cfg(not(target_arch = "wasm32"))]
pub use pairing::{
    pair, push_action_tag, push_host_key, sign_host_join_proof, verify_host_join_proof, verify_push_action,
};
#[cfg(not(target_arch = "wasm32"))]
pub use proxy::{
    PROXY_ENV_KEYS, active_subprocess_env, detect_system_proxy, host_matches_no_proxy, invalidate_system_proxy_cache,
    is_loopback_host, merge_no_proxy_with_loopback, proxy, subprocess_env,
};
#[cfg(not(target_arch = "wasm32"))]
pub use relays::{Relays, device_reach};
#[cfg(not(target_arch = "wasm32"))]
pub use tailscale::{
    AsyncByteStream, BoxStream as TsnetStream, ICEBOW_TSNET_PORT, TsnetSupervisor,
    apply_login_config as apply_tsnet_login_config, clear_config_on_logout as clear_tsnet_config_on_logout,
    default_tsnet_hostname, detect as detect_tailscale, find_tsnet_binary, is_tsnet_available,
    load_config as load_tsnet_config, merge_endpoint_ips as merge_tailscale_ips, random_hex_32,
    save_config as save_tsnet_config, validate_control_url as validate_tsnet_control_url,
    validate_hostname as validate_tsnet_hostname,
};
pub use terms::{
    Code, DialError, Given, Invitation, NotACode, PairError, PortProbe, RelayProbe, SubprocessProxyEnv, SystemProxy,
    Ticket, Transport, TsnetConfig,
};
#[cfg(target_arch = "wasm32")]
pub use web::*;

/// Creates a [`TsnetSupervisor`] wired to Icebow's live outbound proxy settings and long-lived link
/// Tokio runtime.
#[cfg(not(target_arch = "wasm32"))]
pub fn new_tsnet_supervisor(root_home: std::path::PathBuf) -> std::sync::Arc<TsnetSupervisor> {
    TsnetSupervisor::new_with_runtime(
        root_home,
        std::sync::Arc::new(|| {
            let env = proxy::active_subprocess_env();
            (env.set, env.remove)
        }),
        Some(carrier::runtime().handle().clone()),
    )
}

/// Runs an async future on `icebow-link`'s long-lived Tokio runtime (never creating ephemeral
/// runtimes whose drop would abort background tasks).
#[cfg(not(target_arch = "wasm32"))]
pub fn block_on_link<F: std::future::Future>(future: F) -> F::Output {
    carrier::runtime().block_on(future)
}

/// Spawns a background task on `icebow-link`'s long-lived Tokio runtime.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_on_link<F>(future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    carrier::runtime().spawn(future);
}

/// Nudges all cached client `iroh` endpoints after an OS network route transition (e.g., Wi-Fi <-> 5G).
#[cfg(not(target_arch = "wasm32"))]
pub async fn network_changed() {
    proxy::invalidate_os_proxy_cache();
    carrier::nudge_client_endpoints().await;
    nearby::lan::look_again();
}

/// Updates the process-wide proxy settings. Returns `true` if they changed, and then drops the
/// cached `iroh` client endpoints, so the next dial goes through the new proxy.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_proxy(settings: icebow_proto::ProxySettings) -> bool {
    let changed = proxy::choose(settings);
    if changed {
        carrier::clear_client_endpoints();
    }
    changed
}

/// Compares two byte slices in constant time with respect to their contents (returning `false`
/// immediately only when their lengths differ).
pub fn constant_time_eq(given: &[u8], kept: &[u8]) -> bool {
    if given.len() != kept.len() {
        return false;
    }
    let diff = given.iter().zip(kept).fold(0u8, |differs, (a, b)| differs | (a ^ b));
    std::hint::black_box(diff) == 0
}
