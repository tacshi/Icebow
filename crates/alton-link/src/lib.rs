mod bridge;
mod carrier;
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
mod result;
mod tailscale;

pub use carrier::{Hears, Local, Says};
pub use carrier::{Transport, valid_host};
pub use dial::{DialError, dial, dial_via_local_daemon};
pub use doors::{Doors, PortProbe, Way, probe_local, probe_local_async};
pub use kept::{
    awaiting_vouch, device_of, host_name, host_of, keep_host_name, keep_pending_vouch, keep_reach, keep_screen,
    own_host, pair_with, paired, reach_of, screen_of, unpair,
};
pub use line::Line;
pub use listen::{Gate, Invitation, Linked, Listening, Reached, listen};
pub use local::{LocalDoor, home, machine_name, open_locally, other, others, own_program, reach_locally};
pub use nearby::ask_leave_to_look;
pub use pairing::{Code, Given, NotACode, PairError, Ticket, pair, push_action_tag, push_host_key, verify_push_action};
pub use proxy::{
    PROXY_ENV_KEYS, SubprocessProxyEnv, SystemProxy, active_subprocess_env, detect_system_proxy,
    invalidate_system_proxy_cache, merge_no_proxy_with_loopback, proxy, subprocess_env,
};
pub use relays::Relays;
pub use tailscale::{detect as detect_tailscale, merge_endpoint_ips as merge_tailscale_ips};

/// Updates the process-wide proxy settings. Returns `true` if they changed, and then drops the
/// cached `iroh` client endpoints, so the next dial goes through the new proxy.
pub fn set_proxy(settings: alton_proto::ProxySettings) -> bool {
    let changed = proxy::choose(settings);
    if changed {
        carrier::clear_client_endpoints();
    }
    changed
}
