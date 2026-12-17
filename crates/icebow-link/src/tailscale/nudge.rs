//! Mobile embedded `tsnet` dial-failure self-heal policy.
//!
//! On iOS and Android, all paired hosts share a single in-process `tsnet.Server`. Calling
//! `NetworkChange()` (`magicsock.Rebind()`) tears down UDP sockets and DERP connections for the
//! entire node. If one paired computer is simply offline while another computer has a live
//! `tsnet` connection, rebinding the shared node stalls and drops the healthy computer's link.

use std::time::{Duration, Instant};

use icebow_proto::EmbeddedTailscaleState;

/// Minimum wait after node startup, an explicit network change, or the last healthy embedded
/// `tsnet` stream closing before a dial failure may trigger a speculative `NetworkChange`.
pub(crate) const INITIAL_NUDGE_COOLDOWN: Duration = Duration::from_secs(15);

/// Cap on exponential backoff between consecutive speculative dial-failure nudges while no
/// embedded `tsnet` connection succeeds (e.g. every paired host is offline).
pub(crate) const MAX_NUDGE_COOLDOWN: Duration = Duration::from_secs(120);

/// Returns `true` when an embedded `tsnet` dial error could plausibly be caused by a stale local
/// mobile socket, DERP route, or stalled startup (`Starting`/`NoState`), and `false` when the
/// error proves either that the node isn't started/logged in, the target isn't in the tailnet, or
/// the remote peer actively replied over the tailnet.
pub(crate) fn is_nudgeable_embedded_dial_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}").to_ascii_lowercase();
    if msg.contains("built-in tailscale is not running") {
        return msg.contains("(state: starting)") || msg.contains("(state: nostate)");
    }
    !(msg.contains("tsnet node is not started")
        || msg.contains("is not linked into this mobile build")
        || msg.contains("is not a peer in this tailnet")
        || msg.contains("is not a tailnet address")
        || msg.contains("zoned ip addresses are not permitted")
        || msg.contains("connection refused"))
}

/// Pure state machine deciding whether a failed `tsnet:` dial may trigger `NetworkChange()`
/// (`ms.Rebind()` + control-client recovery) on mobile's single shared in-process `tsnet` node.
#[derive(Debug, Default)]
pub(crate) struct DialFailureNudgePolicy {
    state: EmbeddedTailscaleState,
    active_streams: usize,
    /// Anchor timestamp for the current cooldown window (node entered `Starting`/`Running`,
    /// explicit `NetworkChange`, last active stream closed, or last speculative dial-failure nudge).
    cooldown_anchor: Option<Instant>,
    consecutive_nudges: u32,
}

#[allow(dead_code)] // Used by mobile `ffi` backend and unit tests on every target.
impl DialFailureNudgePolicy {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn is_nudgeable_state(state: EmbeddedTailscaleState) -> bool {
        matches!(state, EmbeddedTailscaleState::Starting | EmbeddedTailscaleState::Running)
    }

    /// Updates the embedded `tsnet` node's lifecycle state.
    pub(crate) fn set_state(&mut self, state: EmbeddedTailscaleState, now: Instant) {
        if state == self.state {
            return;
        }
        self.state = state;
        if Self::is_nudgeable_state(state) {
            self.cooldown_anchor = Some(now);
            self.consecutive_nudges = 0;
        } else {
            self.cooldown_anchor = None;
            self.consecutive_nudges = 0;
        }
    }

    /// Records that a live embedded `tsnet` stream opened (TCP connect through `tsnet` succeeded).
    pub(crate) fn on_stream_open(&mut self) {
        self.active_streams = self.active_streams.saturating_add(1);
        self.consecutive_nudges = 0;
    }

    /// Records that a live embedded `tsnet` stream closed/dropped.
    pub(crate) fn on_stream_close(&mut self, now: Instant) {
        self.active_streams = self.active_streams.saturating_sub(1);
        if self.active_streams == 0 {
            self.cooldown_anchor = Some(now);
            self.consecutive_nudges = 0;
        }
    }

    /// Records an explicit OS/app-driven network change (e.g. Wi-Fi <-> 5G or foreground resume).
    pub(crate) fn on_explicit_network_change(&mut self, now: Instant) {
        self.cooldown_anchor = Some(now);
        self.consecutive_nudges = 0;
    }

    /// Current backoff cooldown before the next speculative dial-failure nudge is allowed.
    pub(crate) fn current_cooldown(&self) -> Duration {
        let factor = 1u32.checked_shl(self.consecutive_nudges.min(4)).unwrap_or(16);
        INITIAL_NUDGE_COOLDOWN.saturating_mul(factor).min(MAX_NUDGE_COOLDOWN)
    }

    /// Returns `true` and advances the backoff state if a speculative `NetworkChange()` is safe
    /// and due right now.
    pub(crate) fn should_nudge(&mut self, now: Instant) -> bool {
        if !Self::is_nudgeable_state(self.state) || self.active_streams > 0 {
            return false;
        }
        let cooldown = self.current_cooldown();
        if let Some(anchor) = self.cooldown_anchor
            && now.saturating_duration_since(anchor) < cooldown
        {
            return false;
        }
        self.cooldown_anchor = Some(now);
        self.consecutive_nudges = self.consecutive_nudges.saturating_add(1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_nudges_while_another_host_has_active_tsnet_stream() {
        let mut policy = DialFailureNudgePolicy::new();
        let t0 = Instant::now();
        policy.set_state(EmbeddedTailscaleState::Running, t0);
        policy.on_stream_open();

        // Even long after startup, an offline second host must never trigger ms.Rebind()
        // while the healthy host holds an active embedded tsnet stream.
        assert!(!policy.should_nudge(t0 + Duration::from_secs(30)));
        assert!(!policy.should_nudge(t0 + Duration::from_secs(300)));
    }

    #[test]
    fn respects_startup_grace_nudges_stalled_starting_and_ignores_non_nudgeable_states() {
        let mut policy = DialFailureNudgePolicy::new();
        let t0 = Instant::now();

        assert!(!policy.should_nudge(t0));
        policy.set_state(EmbeddedTailscaleState::NeedsLogin, t0);
        assert!(!policy.should_nudge(t0 + Duration::from_secs(120)));
        policy.set_state(EmbeddedTailscaleState::Stopped, t0 + Duration::from_secs(120));
        assert!(!policy.should_nudge(t0 + Duration::from_secs(240)));

        // Starting gets a full startup grace window before nudging if control startup stalls.
        let t_start = t0 + Duration::from_secs(240);
        policy.set_state(EmbeddedTailscaleState::Starting, t_start);
        assert!(!policy.should_nudge(t_start + Duration::from_secs(5)));
        assert!(!policy.should_nudge(t_start + INITIAL_NUDGE_COOLDOWN - Duration::from_secs(1)));
        assert!(policy.should_nudge(t_start + INITIAL_NUDGE_COOLDOWN));

        // Transitioning to Running resets the grace window so fresh sockets aren't rebound.
        let t_run = t_start + Duration::from_secs(30);
        policy.set_state(EmbeddedTailscaleState::Running, t_run);
        assert!(!policy.should_nudge(t_run + Duration::from_secs(5)));
        assert!(!policy.should_nudge(t_run + INITIAL_NUDGE_COOLDOWN - Duration::from_secs(1)));
        assert!(policy.should_nudge(t_run + INITIAL_NUDGE_COOLDOWN));
    }

    #[test]
    fn backs_off_exponentially_when_all_hosts_are_offline_and_resets_on_recovery() {
        let mut policy = DialFailureNudgePolicy::new();
        let t0 = Instant::now();
        policy.set_state(EmbeddedTailscaleState::Running, t0);

        // Nudge 1 after 15s -> next cooldown 30s.
        let t1 = t0 + Duration::from_secs(15);
        assert!(policy.should_nudge(t1));
        assert!(!policy.should_nudge(t1 + Duration::from_secs(29)));

        // Nudge 2 after +30s -> next cooldown 60s.
        let t2 = t1 + Duration::from_secs(30);
        assert!(policy.should_nudge(t2));
        assert!(!policy.should_nudge(t2 + Duration::from_secs(59)));

        // Nudge 3 after +60s -> next cooldown 120s (capped).
        let t3 = t2 + Duration::from_secs(60);
        assert!(policy.should_nudge(t3));
        assert!(!policy.should_nudge(t3 + Duration::from_secs(119)));

        let t4 = t3 + Duration::from_secs(120);
        assert!(policy.should_nudge(t4));
        assert_eq!(policy.current_cooldown(), MAX_NUDGE_COOLDOWN);

        // Once a peer connects and later disconnects (e.g. silent network drop), backoff resets
        // to the initial 15s grace window after the last stream closes.
        policy.on_stream_open();
        assert!(!policy.should_nudge(t4 + Duration::from_secs(500)));
        let t_drop = t4 + Duration::from_secs(500);
        policy.on_stream_close(t_drop);
        assert!(!policy.should_nudge(t_drop + Duration::from_secs(10)));
        assert!(policy.should_nudge(t_drop + INITIAL_NUDGE_COOLDOWN));
    }

    #[test]
    fn explicit_network_change_resets_backoff_and_grace_window() {
        let mut policy = DialFailureNudgePolicy::new();
        let t0 = Instant::now();
        policy.set_state(EmbeddedTailscaleState::Running, t0);
        assert!(policy.should_nudge(t0 + INITIAL_NUDGE_COOLDOWN));
        assert_eq!(policy.current_cooldown(), Duration::from_secs(30));

        let t_net = t0 + Duration::from_secs(20);
        policy.on_explicit_network_change(t_net);
        assert_eq!(policy.current_cooldown(), INITIAL_NUDGE_COOLDOWN);
        assert!(!policy.should_nudge(t_net + Duration::from_secs(14)));
        assert!(policy.should_nudge(t_net + INITIAL_NUDGE_COOLDOWN));
    }

    #[test]
    fn classifies_non_network_embedded_dial_errors_as_non_nudgeable() {
        assert!(!is_nudgeable_embedded_dial_error(&anyhow::anyhow!("tsnet node is not started")));
        assert!(!is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "built-in Tailscale is not running (state: NeedsLogin)"
        )));
        assert!(!is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "built-in Tailscale is not running (state: Stopped)"
        )));
        assert!(!is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "built-in Tailscale FFI library is not linked into this mobile build"
        )));
        assert!(!is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "target IP 100.64.0.9 is not a peer in this tailnet"
        )));
        assert!(!is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "dial tcp 100.64.0.9:44330: connect: connection refused"
        )));

        assert!(is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "built-in Tailscale is not running (state: Starting)"
        )));
        assert!(is_nudgeable_embedded_dial_error(&anyhow::anyhow!(
            "built-in Tailscale is not running (state: NoState)"
        )));
        assert!(is_nudgeable_embedded_dial_error(&anyhow::anyhow!("dial tcp 100.64.0.9:44330: i/o timeout")));
        assert!(is_nudgeable_embedded_dial_error(&anyhow::anyhow!("context deadline exceeded")));
    }
}
