//! Automatic lifecycle and liveness tracking for cross-computer localhost tunnels.
//!
//! Releases a local tunnel automatically when:
//! 1. An Icebow-managed dev server on the target machine exits or is stopped (`Update::Terminals`),
//!    confirmed with an immediate remote loopback probe (plus a brief recheck if the server is
//!    still draining its socket).
//! 2. Any remote dev server (including unmanaged servers started in a regular shell or external
//!    terminal) stops listening on the forwarded port, detected via periodic `Open::Probe` checks
//!    requiring consecutive closed confirmations so brief dev-server restarts survive.
//! 3. The target machine disables `"Allow paired computers to preview here"` (`allow_tunnels =
//!    false` or `PortProbe::Denied`).

use crate::i18n::{tr, tr_args_string};
use std::{collections::HashMap, time::Duration};

use icebow_client::PortProbe;
use icebow_proto::Shell;

use super::*;
use crate::terminal::running_dev_server_ports;

/// Interval between liveness probes while all active tunnels on this host appear healthy.
const TUNNEL_POLL_HEALTHY: Duration = Duration::from_secs(15);
/// Faster confirmation interval once a tunnel fails one probe.
const TUNNEL_POLL_RECHECK: Duration = Duration::from_secs(2);
/// Follow-up delay after a managed dev server exits if its socket has not closed yet.
const DEV_SERVER_STOP_RECHECK: Duration = Duration::from_millis(600);
/// Consecutive `PortProbe::Closed` checks required before auto-releasing an unmanaged tunnel.
const CLOSED_PROBES_BEFORE_RELEASE: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TunnelState {
    epoch: u64,
    closed_probes: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TunnelReleaseReason {
    ServerStopped,
    TunnelsDisabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ManagedStopOutcome {
    Ignore,
    Release(TunnelReleaseReason),
    StillOpen,
}

#[derive(Default)]
pub(super) struct TunnelWatch {
    running: bool,
    next_epoch: u64,
    states: HashMap<u16, TunnelState>,
}

impl TunnelWatch {
    pub(super) fn opened(&mut self, remote: u16) -> u64 {
        self.next_epoch = self.next_epoch.wrapping_add(1);
        let epoch = self.next_epoch;
        self.states.insert(remote, TunnelState { epoch, closed_probes: 0 });
        epoch
    }

    pub(super) fn removed(&mut self, remote: u16) {
        self.states.remove(&remote);
    }

    pub(super) fn clear(&mut self) {
        self.states.clear();
    }

    pub(super) fn reset_closed_streaks(&mut self) {
        for state in self.states.values_mut() {
            state.closed_probes = 0;
        }
    }

    pub(super) fn snapshot(&mut self, active: &[Tunnel]) -> Vec<(u16, u64)> {
        self.states.retain(|port, _| active.iter().any(|t| t.remote == *port));
        active
            .iter()
            .map(|t| {
                let state = self.states.entry(t.remote).or_insert_with(|| {
                    self.next_epoch = self.next_epoch.wrapping_add(1);
                    TunnelState { epoch: self.next_epoch, closed_probes: 0 }
                });
                (t.remote, state.epoch)
            })
            .collect()
    }

    pub(super) fn snapshot_ports(&self, ports: &[u16]) -> Vec<(u16, u64)> {
        ports.iter().filter_map(|&port| self.states.get(&port).map(|state| (port, state.epoch))).collect()
    }

    pub(super) fn still_matching(&self, targets: &[(u16, u64)]) -> Vec<(u16, u64)> {
        targets
            .iter()
            .copied()
            .filter(|&(port, epoch)| self.states.get(&port).is_some_and(|state| state.epoch == epoch))
            .collect()
    }

    /// Applies one periodic liveness probe result; returns the release reason when the tunnel
    /// should be closed.
    pub(super) fn record_probe(&mut self, remote: u16, epoch: u64, probe: PortProbe) -> Option<TunnelReleaseReason> {
        let state = self.states.get_mut(&remote)?;
        if state.epoch != epoch {
            return None;
        }
        match probe {
            PortProbe::Open | PortProbe::Unavailable => {
                state.closed_probes = 0;
                None
            }
            PortProbe::Denied => Some(TunnelReleaseReason::TunnelsDisabled),
            PortProbe::Closed => {
                state.closed_probes = state.closed_probes.saturating_add(1);
                (state.closed_probes >= CLOSED_PROBES_BEFORE_RELEASE).then_some(TunnelReleaseReason::ServerStopped)
            }
        }
    }

    /// Applies a probe result triggered by an authoritative `Update::Terminals` dev-server stop.
    pub(super) fn record_managed_stop_probe(
        &mut self,
        remote: u16,
        epoch: u64,
        probe: PortProbe,
    ) -> ManagedStopOutcome {
        let Some(state) = self.states.get(&remote) else {
            return ManagedStopOutcome::Ignore;
        };
        if state.epoch != epoch {
            return ManagedStopOutcome::Ignore;
        }
        match probe {
            PortProbe::Closed | PortProbe::Unavailable => {
                ManagedStopOutcome::Release(TunnelReleaseReason::ServerStopped)
            }
            PortProbe::Denied => ManagedStopOutcome::Release(TunnelReleaseReason::TunnelsDisabled),
            PortProbe::Open => ManagedStopOutcome::StillOpen,
        }
    }

    pub(super) fn next_poll_delay(&self) -> Duration {
        if self.states.values().any(|state| state.closed_probes > 0) {
            TUNNEL_POLL_RECHECK
        } else {
            TUNNEL_POLL_HEALTHY
        }
    }
}

/// Returns active tunnel remote ports whose managed dev server transitioned from running to stopped.
pub(super) fn stopped_dev_server_tunnel_ports(
    active: &[Tunnel],
    prev_running: &[u16],
    next_running: &[u16],
) -> Vec<u16> {
    active.iter().map(|t| t.remote).filter(|port| prev_running.contains(port) && !next_running.contains(port)).collect()
}

/// Formats a concise toast notice when one or more tunnels are auto-released.
pub(super) fn tunnel_release_notice(host: &str, released: &[Tunnel], reason: TunnelReleaseReason) -> Option<String> {
    match released {
        [] => None,
        [tunnel] => {
            let why = match reason {
                TunnelReleaseReason::ServerStopped => tr("app.host_tunnels.server_stopped"),
                TunnelReleaseReason::TunnelsDisabled => tr("app.host_tunnels.previews_turned_off"),
            };
            if tunnel.local == tunnel.remote {
                Some(tr_args_string(
                    "app.host_tunnels.released_tunnel_port_host_why",
                    &[("port", &tunnel.local), ("host", &host), ("why", &why)],
                ))
            } else {
                Some(tr_args_string(
                    "app.host_tunnels.released_tunnel_port_host_remote_why",
                    &[("port", &tunnel.local), ("host", &host), ("remote", &tunnel.remote), ("why", &why)],
                ))
            }
        }
        many => {
            let why = match reason {
                TunnelReleaseReason::ServerStopped => tr("app.host_tunnels.servers_stopped"),
                TunnelReleaseReason::TunnelsDisabled => tr("app.host_tunnels.previews_turned_off"),
            };
            Some(tr_args_string(
                "app.host_tunnels.released_count_tunnels_to_host_why",
                &[("count", &many.len()), ("host", &host), ("why", &why)],
            ))
        }
    }
}

impl Host {
    pub(crate) fn has_tunnel_to(&self, remote: u16) -> bool {
        self.tunnels.with_untracked(|all| all.iter().any(|t| t.remote == remote))
    }

    pub(super) fn release_tunnels_with_notice(&self, releases: &[(u16, TunnelReleaseReason)]) {
        if releases.is_empty() {
            return;
        }
        let mut stopped = Vec::new();
        let mut disabled = Vec::new();
        let current = self.tunnels.get_untracked();
        for &(remote, reason) in releases {
            let Some(&tunnel) = current.iter().find(|t| t.remote == remote) else {
                continue;
            };
            self.stop_forward(remote);
            match reason {
                TunnelReleaseReason::ServerStopped => stopped.push(tunnel),
                TunnelReleaseReason::TunnelsDisabled => disabled.push(tunnel),
            }
        }
        if !disabled.is_empty() {
            self.announce_released_tunnels(&disabled, TunnelReleaseReason::TunnelsDisabled);
        } else if !stopped.is_empty() {
            self.announce_released_tunnels(&stopped, TunnelReleaseReason::ServerStopped);
        }
    }

    pub(super) fn announce_released_tunnels(&self, released: &[Tunnel], reason: TunnelReleaseReason) {
        let host = self.host_name.get_untracked().unwrap_or_else(|| tr("app.host_tunnels.your_host"));
        if let Some(msg) = tunnel_release_notice(&host, released, reason) {
            self.say(msg);
        }
    }

    pub(crate) fn stop_all_forwards(&self) {
        let remotes: Vec<u16> = self.tunnels.with_untracked(|all| all.iter().map(|t| t.remote).collect());
        if !remotes.is_empty() {
            self.client.with(|client| {
                for remote in remotes {
                    client.stop_forward(remote);
                }
            });
            self.tunnels.set(Vec::new());
        }
        self.tunnel_watch.with(TunnelWatch::clear);
    }

    pub(super) fn reset_tunnel_watch_streaks(&self) {
        self.tunnel_watch.with(TunnelWatch::reset_closed_streaks);
    }

    pub(super) fn stopped_tunneled_dev_server_ports(&self, next_shells: &[Shell]) -> Vec<u16> {
        if !self.elsewhere {
            return Vec::new();
        }
        let active = self.tunnels.get_untracked();
        if active.is_empty() {
            return Vec::new();
        }
        let prev_running = self.shells.running_dev_server_ports_untracked();
        if prev_running.is_empty() {
            return Vec::new();
        }
        let next_running = running_dev_server_ports(next_shells);
        stopped_dev_server_tunnel_ports(&active, &prev_running, &next_running)
    }

    pub(super) fn ensure_tunnel_watch(self) {
        if !self.elsewhere {
            return;
        }
        let should_spawn = self.tunnel_watch.with(|watch| {
            if watch.running {
                false
            } else {
                watch.running = true;
                true
            }
        });
        if !should_spawn {
            return;
        }
        self.task(async move {
            loop {
                let delay = self.tunnel_watch.with(|watch| watch.next_poll_delay());
                timer(delay).await;
                if self.ended.get_untracked() {
                    self.tunnel_watch.with(|watch| {
                        watch.clear();
                        watch.running = false;
                    });
                    break;
                }
                let active = self.tunnels.get_untracked();
                if active.is_empty() {
                    self.tunnel_watch.with(|watch| {
                        watch.clear();
                        watch.running = false;
                    });
                    break;
                }
                if !self.link.with_untracked(|link| *link == Link::Connected) {
                    self.tunnel_watch.with(TunnelWatch::reset_closed_streaks);
                    continue;
                }
                if untracked(lifecycle) == Lifecycle::Background {
                    continue;
                }
                let targets = self.tunnel_watch.with(|watch| watch.snapshot(&active));
                if targets.is_empty() {
                    continue;
                }
                let ports: Vec<u16> = targets.iter().map(|&(port, _)| port).collect();
                let prober = self.port_prober();
                let Some(results) = off_thread(move || prober.probe_many(&ports)).await else {
                    continue;
                };
                if self.ended.get_untracked() {
                    self.tunnel_watch.with(|watch| {
                        watch.clear();
                        watch.running = false;
                    });
                    break;
                }
                let mut to_release = Vec::new();
                self.tunnel_watch.with(|watch| {
                    for (port, probe) in results {
                        if let Some(&(_, epoch)) = targets.iter().find(|&&(p, _)| p == port)
                            && let Some(reason) = watch.record_probe(port, epoch, probe)
                        {
                            to_release.push((port, reason));
                        }
                    }
                });
                self.release_tunnels_with_notice(&to_release);
                if self.tunnels.with_untracked(Vec::is_empty) {
                    self.tunnel_watch.with(|watch| {
                        watch.clear();
                        watch.running = false;
                    });
                    break;
                }
            }
        });
    }

    pub(super) fn check_stopped_dev_server_tunnels(self, ports: Vec<u16>) {
        if !self.elsewhere || ports.is_empty() {
            return;
        }
        let targets = self.tunnel_watch.with(|watch| watch.snapshot_ports(&ports));
        if targets.is_empty() {
            return;
        }
        self.task(async move {
            let mut pending = targets;
            for attempt in 0..2 {
                if attempt > 0 {
                    timer(DEV_SERVER_STOP_RECHECK).await;
                }
                if self.ended.get_untracked() || !self.link.with_untracked(|link| *link == Link::Connected) {
                    return;
                }
                pending = self.tunnel_watch.with(|watch| watch.still_matching(&pending));
                if pending.is_empty() {
                    return;
                }
                let probe_ports: Vec<u16> = pending.iter().map(|&(port, _)| port).collect();
                let prober = self.port_prober();
                let Some(results) = off_thread(move || prober.probe_many(&probe_ports)).await else {
                    return;
                };
                if self.ended.get_untracked() {
                    return;
                }
                let mut to_release = Vec::new();
                let mut still_open = Vec::new();
                self.tunnel_watch.with(|watch| {
                    for (port, probe) in results {
                        let Some(&(_, epoch)) = pending.iter().find(|&&(p, _)| p == port) else {
                            continue;
                        };
                        match watch.record_managed_stop_probe(port, epoch, probe) {
                            ManagedStopOutcome::Release(reason) => to_release.push((port, reason)),
                            ManagedStopOutcome::StillOpen => still_open.push((port, epoch)),
                            ManagedStopOutcome::Ignore => {}
                        }
                    }
                });
                self.release_tunnels_with_notice(&to_release);
                if still_open.is_empty() {
                    return;
                }
                pending = still_open;
            }
        });
    }

    pub(crate) fn tunnels(&self) -> Vec<Tunnel> {
        self.tunnels.get()
    }

    fn upsert_tunnel(all: &mut Vec<Tunnel>, remote: u16, local: u16) {
        if let Some(existing) = all.iter_mut().find(|t| t.remote == remote) {
            existing.local = local;
        } else {
            all.push(Tunnel { remote, local });
        }
    }

    pub(crate) fn forward_port(&self, remote: u16) -> Option<u16> {
        let result = self.client.with(|client| client.forward(remote));
        match result {
            Ok(local) => {
                self.tunnels.update(|all| Self::upsert_tunnel(all, remote, local));
                self.tunnel_watch.with(|watch| watch.opened(remote));
                self.ensure_tunnel_watch();
                Some(local)
            }
            Err(why) => {
                self.say(why);
                None
            }
        }
    }

    pub(crate) fn stop_forward(&self, remote: u16) {
        self.client.with(|client| client.stop_forward(remote));
        self.tunnel_watch.with(|watch| watch.removed(remote));
        self.tunnels.update(|all| all.retain(|t| t.remote != remote));
    }

    pub(crate) fn port_prober(&self) -> icebow_client::PortProber {
        self.client.with(|client| client.port_prober())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_probe_requires_two_consecutive_closed_checks_and_survives_restarts() {
        let mut watch = TunnelWatch::default();
        let epoch = watch.opened(4322);
        assert_eq!(watch.next_poll_delay(), TUNNEL_POLL_HEALTHY);

        // Single Closed probe moves to faster confirmation poll without releasing yet.
        assert_eq!(watch.record_probe(4322, epoch, PortProbe::Closed), None);
        assert_eq!(watch.next_poll_delay(), TUNNEL_POLL_RECHECK);

        // Server comes back up after a brief restart -> resets closed streak.
        assert_eq!(watch.record_probe(4322, epoch, PortProbe::Open), None);
        assert_eq!(watch.next_poll_delay(), TUNNEL_POLL_HEALTHY);

        // Unavailable (disconnect/older daemon) never releases and clears streak.
        assert_eq!(watch.record_probe(4322, epoch, PortProbe::Closed), None);
        assert_eq!(watch.record_probe(4322, epoch, PortProbe::Unavailable), None);
        assert_eq!(watch.next_poll_delay(), TUNNEL_POLL_HEALTHY);

        // Two consecutive Closed probes release the tunnel.
        assert_eq!(watch.record_probe(4322, epoch, PortProbe::Closed), None);
        assert_eq!(watch.record_probe(4322, epoch, PortProbe::Closed), Some(TunnelReleaseReason::ServerStopped));
    }

    #[test]
    fn denied_releases_immediately_and_stale_epochs_are_ignored() {
        let mut watch = TunnelWatch::default();
        let first = watch.opened(4322);
        assert_eq!(watch.record_probe(4322, first, PortProbe::Closed), None);

        // Re-opening bumps epoch and resets closed streak; stale Closed from `first` is ignored.
        let second = watch.opened(4322);
        assert_ne!(first, second);
        assert_eq!(watch.record_probe(4322, first, PortProbe::Closed), None);
        assert_eq!(watch.record_probe(4322, first, PortProbe::Denied), None);
        assert_eq!(watch.next_poll_delay(), TUNNEL_POLL_HEALTHY);

        // Denied on the current epoch releases immediately.
        assert_eq!(watch.record_probe(4322, second, PortProbe::Denied), Some(TunnelReleaseReason::TunnelsDisabled));
    }

    #[test]
    fn managed_dev_server_stop_releases_on_closed_denied_or_unavailable_but_keeps_still_open() {
        let mut watch = TunnelWatch::default();
        let epoch = watch.opened(5173);

        assert_eq!(watch.record_managed_stop_probe(5173, epoch, PortProbe::Open), ManagedStopOutcome::StillOpen);
        assert_eq!(
            watch.record_managed_stop_probe(5173, epoch, PortProbe::Closed),
            ManagedStopOutcome::Release(TunnelReleaseReason::ServerStopped)
        );
        assert_eq!(
            watch.record_managed_stop_probe(5173, epoch, PortProbe::Denied),
            ManagedStopOutcome::Release(TunnelReleaseReason::TunnelsDisabled)
        );
        assert_eq!(
            watch.record_managed_stop_probe(5173, epoch, PortProbe::Unavailable),
            ManagedStopOutcome::Release(TunnelReleaseReason::ServerStopped)
        );

        // Stale epoch after re-open is ignored.
        let next = watch.opened(5173);
        assert_eq!(watch.record_managed_stop_probe(5173, epoch, PortProbe::Closed), ManagedStopOutcome::Ignore);
        assert_eq!(
            watch.record_managed_stop_probe(5173, next, PortProbe::Closed),
            ManagedStopOutcome::Release(TunnelReleaseReason::ServerStopped)
        );
    }

    #[test]
    fn tunnel_release_notice_formats_single_remapped_and_multiple_releases() {
        assert_eq!(tunnel_release_notice("ROCKYPC", &[], TunnelReleaseReason::ServerStopped), None);

        let single = [Tunnel { remote: 4322, local: 4322 }];
        assert_eq!(
            tunnel_release_notice("ROCKYPC", &single, TunnelReleaseReason::ServerStopped).as_deref(),
            Some("Released tunnel :4322 \u{2192} ROCKYPC (server stopped).")
        );
        assert_eq!(
            tunnel_release_notice("ROCKYPC", &single, TunnelReleaseReason::TunnelsDisabled).as_deref(),
            Some("Released tunnel :4322 \u{2192} ROCKYPC (previews turned off).")
        );

        let remapped = [Tunnel { remote: 5173, local: 5174 }];
        assert_eq!(
            tunnel_release_notice("ROCKYPC", &remapped, TunnelReleaseReason::ServerStopped).as_deref(),
            Some("Released tunnel :5174 \u{2192} ROCKYPC:5173 (server stopped).")
        );

        let multiple = [Tunnel { remote: 4322, local: 4322 }, Tunnel { remote: 5173, local: 5173 }];
        assert_eq!(
            tunnel_release_notice("ROCKYPC", &multiple, TunnelReleaseReason::ServerStopped).as_deref(),
            Some("Released 2 tunnels to ROCKYPC (servers stopped).")
        );
        assert_eq!(
            tunnel_release_notice("ROCKYPC", &multiple, TunnelReleaseReason::TunnelsDisabled).as_deref(),
            Some("Released 2 tunnels to ROCKYPC (previews turned off).")
        );
    }

    #[test]
    fn stopped_dev_server_tunnel_ports_matches_only_transitioned_active_tunnels() {
        let active = vec![Tunnel { remote: 4322, local: 4322 }, Tunnel { remote: 5173, local: 5173 }];
        // 4322 stopped, 5173 still running, 8080 stopped (not tunneled).
        let stopped = stopped_dev_server_tunnel_ports(&active, &[4322, 5173, 8080], &[5173]);
        assert_eq!(stopped, vec![4322]);

        // Unmanaged tunnel (was never in prev_running) is not flagged as a managed stop.
        let unmanaged = stopped_dev_server_tunnel_ports(&active, &[5173], &[5173]);
        assert!(unmanaged.is_empty());
    }
}
