mod bridge;
mod carrier;
mod conn;
mod dial;
mod doors;
mod kept;
mod line;
mod listen;
mod local;
mod nearby;
mod pairing;
mod proxy;
mod relays;
mod tailscale;

pub use carrier::{Hears, Local, RelayProbe, Says, Transport, probe_relay, probe_relay_async, valid_host};
pub use dial::{DialCancel, DialError, dial, dial_until, dial_via_local_daemon};
pub use doors::{Doors, PortProbe, Way, probe_local, probe_local_async};
pub use kept::{
    awaiting_vouch, device_of, host_name, host_of, keep_host_name, keep_pending_vouch, keep_reach, keep_screen,
    own_host, pair_with, paired, reach_of, screen_of, unpair,
};
pub use line::Line;
pub use listen::{Gate, Invitation, Linked, Listening, Reached, listen, listen_with_tsnet};
pub use local::{
    LocalDoor, LocalHostState, LocalLock, home, machine_name, open_locally, open_locally_locked, other, others,
    own_program, probe_local_host, reach_locally,
};
pub use nearby::ask_leave_to_look;
pub use pairing::{
    Code, Given, NotACode, PairError, Ticket, pair, push_action_tag, push_host_key, sign_host_join_proof,
    verify_host_join_proof, verify_push_action,
};
pub use proxy::{
    PROXY_ENV_KEYS, SubprocessProxyEnv, SystemProxy, active_subprocess_env, detect_system_proxy,
    invalidate_system_proxy_cache, merge_no_proxy_with_loopback, proxy, subprocess_env,
};
pub use relays::{Relays, device_reach};
pub use tailscale::{
    AsyncByteStream, BoxStream as TsnetStream, ICEBOW_TSNET_PORT, TsnetConfig, TsnetSupervisor,
    apply_login_config as apply_tsnet_login_config, clear_config_on_logout as clear_tsnet_config_on_logout,
    default_tsnet_hostname, detect as detect_tailscale, find_tsnet_binary, is_tsnet_available,
    load_config as load_tsnet_config, merge_endpoint_ips as merge_tailscale_ips, save_config as save_tsnet_config,
    validate_control_url as validate_tsnet_control_url, validate_hostname as validate_tsnet_hostname,
};

/// Creates a [`TsnetSupervisor`] wired to Icebow's live outbound proxy settings and long-lived link
/// Tokio runtime.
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
pub fn block_on_link<F: std::future::Future>(future: F) -> F::Output {
    carrier::runtime().block_on(future)
}

/// Spawns a background task on `icebow-link`'s long-lived Tokio runtime.
pub fn spawn_on_link<F>(future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    carrier::runtime().spawn(future);
}

/// Nudges all cached client `iroh` endpoints after an OS network route transition (e.g., Wi-Fi <-> 5G).
pub async fn network_changed() {
    proxy::invalidate_os_proxy_cache();
    carrier::nudge_client_endpoints().await;
}

/// Updates the process-wide proxy settings. Returns `true` if they changed, and then drops the
/// cached `iroh` client endpoints, so the next dial goes through the new proxy.
pub fn set_proxy(settings: icebow_proto::ProxySettings) -> bool {
    let changed = proxy::choose(settings);
    if changed {
        carrier::clear_client_endpoints();
    }
    changed
}
