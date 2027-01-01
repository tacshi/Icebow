use crate::i18n::{tr, tr_string};
use icebow_proto::{Bytes, Call, RexAddMode, RexListSnapshot, RexSplitDirection, RexSplitSide};
use nsh_core::{platform::Lifecycle, prelude::*, time::unix_ms};

use self::edits::{
    apply_add_pane_to_host, apply_close_pane_to_host, apply_close_window_to_host, apply_float_pane_to_window,
    apply_move_pane_to_window, apply_set_layer_state_to_window, clamp_floating_bounds, layout_contains,
    layout_pair_indices, layout_swap_blocks, pending_float_block, pending_window_block, rebuild_window_block_ids,
};
use self::pending::{PendingRexOp, same_host_key};
use super::{Host, RexCache};
use crate::terminal::emulator::RemoteTerminal;

mod edits;
mod feed;
mod identity;
pub(super) mod pending;
mod regroup;

pub(crate) use edits::layout_resize_split;
pub(crate) use feed::RexSizeMismatch;
pub(super) use feed::RexTerminalFeed;
pub(crate) use identity::{RexServerIdentity, is_local_rex_endpoint};
pub(super) use pending::PendingRexQueue;

fn magic_dns_suffix_from_settings(settings: &icebow_proto::HostSettings) -> Option<String> {
    let from_dns = |dns: Option<&str>| {
        dns.and_then(|d| {
            let trimmed = d.trim().trim_end_matches('.');
            trimmed.split_once('.').map(|(_, suffix)| suffix.to_ascii_lowercase()).filter(|s| !s.is_empty())
        })
    };
    if let Some(emb) = settings.tailscale.embedded.as_ref() {
        if let Some(suffix) = from_dns(emb.dns_name.as_deref()) {
            return Some(suffix);
        }
        if let Some(tailnet) = emb
            .tailnet_name
            .as_deref()
            .map(|s| s.trim().trim_matches('.').to_ascii_lowercase())
            .filter(|s| s.contains('.'))
        {
            return Some(tailnet);
        }
    }
    from_dns(settings.tailscale.dns_name.as_deref())
}

pub(super) fn pane_gone(error: &str, session: &str, block: &str) -> bool {
    !block.is_empty()
        && (error.contains("Rex not_found: block not found")
            || error.contains("Rex not_found: session not found")
            || error.contains(&format!("Rex terminal block `{block}` not found"))
            || error.contains(&format!("Rex session `{session}` not found")))
}

pub(crate) type RexWatchWindowTarget = (String, String, String, Vec<String>, Option<usize>);

impl Host {
    pub(crate) fn rex_add_host(&self, label: Option<String>, host: String, port: Option<u16>) {
        self.rex_add_host_full(label, host, port, Vec::new(), None);
    }

    pub(crate) fn rex_add_host_full(
        &self,
        label: Option<String>,
        host: String,
        port: Option<u16>,
        endpoints: Vec<String>,
        icon: Option<String>,
    ) {
        if !self.ask(Call::RexAddHost { label, host, port, endpoints, icon }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Adds a Rex host via `Call::RexAddHost` and awaits the daemon's real response so confirmation
    /// toasts and error messages reflect the actual outcome (never reporting success optimistically).
    pub(crate) fn rex_add_host_confirmed(self, pair: icebow_proto::RexPairInfo, on_ok: impl FnOnce() + 'static) {
        let shown_name = pair.name.clone().unwrap_or_else(|| pair.host.clone());
        let asker = self.asker();
        let call = Call::RexAddHost {
            label: pair.name,
            host: pair.host,
            port: pair.port,
            endpoints: pair.endpoints,
            icon: pair.icon,
        };
        self.spawn_task(async move {
            match asker.answer(call, std::time::Duration::from_secs(10)).await {
                Ok(_) => {
                    self.say(crate::i18n::tr_args("settings.network.rex.paired_toast", &[("name", &shown_name)]));
                    on_ok();
                }
                Err(err) => {
                    self.say(crate::i18n::tr_args("settings.network.rex.pair_failed_toast", &[("error", &err)]));
                }
            }
        });
    }

    pub(crate) fn rex_update_host(
        &self,
        id: &str,
        label: Option<String>,
        icon: Option<String>,
        endpoints: Option<Vec<String>>,
    ) {
        if !self.ask(Call::RexUpdateHost { id: id.to_owned(), label, icon, endpoints }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_remove_host(&self, id: &str) {
        self.rex_clear_host_errors(id);
        if !self.ask(Call::RexRemoveHost { id: id.to_owned() }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_set_enabled(&self, id: &str, enabled: bool) {
        if !enabled {
            self.rex_clear_host_errors(id);
        }
        if !self.ask(Call::RexSetEnabled { id: id.to_owned(), enabled }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Returns `true` when `host_id` is present in this host's Rex server list (or before the
    /// host's first `HostSettings` snapshot has arrived).
    pub(crate) fn rex_has_host(&self, host_id: &str) -> bool {
        self.settings
            .with(|s| s.as_ref().is_none_or(|st| st.rex_hosts.iter().any(|h| rex_status_matches_host(h, host_id))))
    }

    /// Returns `true` when the Rex host matching `host_id` is configured/discovered on this Icebow
    /// host and currently intentionally disconnected (`enabled == false`).
    pub(crate) fn rex_host_disabled(&self, host_id: &str) -> bool {
        self.settings.with(|s| {
            s.as_ref().is_some_and(|st| {
                st.rex_hosts.iter().find(|h| rex_status_matches_host(h, host_id)).is_some_and(|h| !h.enabled)
            })
        })
    }

    pub(super) fn rex_host_disabled_untracked(&self, host_id: &str) -> bool {
        self.settings.with_untracked(|s| {
            s.as_ref().is_some_and(|st| {
                st.rex_hosts.iter().find(|h| rex_status_matches_host(h, host_id)).is_some_and(|h| !h.enabled)
            })
        })
    }

    /// Dismisses the cached error banner for one Rex pane without altering its terminal snapshot.
    pub(crate) fn rex_dismiss_pane_error(&self, key: &(String, String, String)) {
        self.rex.update(|r| {
            r.pane_errors.retain(|(h, s, b), _| {
                !((h == &key.0 || h.eq_ignore_ascii_case(&key.0)) && s == &key.1 && b == &key.2)
            });
            if r.pane_target
                .as_ref()
                .is_some_and(|(h, s, b)| (h == &key.0 || h.eq_ignore_ascii_case(&key.0)) && s == &key.1 && b == &key.2)
            {
                r.pane_error = None;
            }
        });
    }

    pub(crate) fn rex_clear_host_errors(&self, host_query: &str) {
        let mut names = vec![host_query.to_owned()];
        self.settings.with_untracked(|s| {
            if let Some(st) = s.as_ref()
                && let Some(matched) = st.rex_hosts.iter().find(|h| rex_status_matches_host(h, host_query))
            {
                names.push(matched.id.clone());
                names.push(matched.label.clone());
                names.push(matched.host.clone());
            }
        });
        self.rex_clear_errors_for_hosts(&names);
    }

    pub(super) fn rex_clear_errors_for_hosts(&self, host_names: &[String]) {
        if host_names.is_empty() {
            return;
        }
        let matches = |candidate: &str| host_names.iter().any(|n| !n.is_empty() && n.eq_ignore_ascii_case(candidate));
        let needs_clear = self.rex.with_untracked(|r| {
            r.pane_errors.keys().any(|(h, _, _)| matches(h))
                || (r.pane_error.is_some() && r.pane_target.as_ref().is_some_and(|(h, _, _)| matches(h)))
        });
        if !needs_clear {
            return;
        }
        self.rex.update(|r| {
            r.pane_errors.retain(|(h, _, _), _| !matches(h));
            if r.pane_target.as_ref().is_some_and(|(h, _, _)| matches(h)) {
                r.pane_error = None;
            }
        });
    }

    pub(crate) fn rex_set_notify_blocked(&self, id: &str, notify_blocked: bool) {
        if !self.ask(Call::RexSetNotifyBlocked { id: id.to_owned(), notify_blocked }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_tailnet_peers(&self) -> Vec<icebow_proto::TailscalePeer> {
        self.rex_peers.get()
    }

    pub(crate) fn rex_peers_loading(&self) -> bool {
        self.rex_peers_loading.get()
    }

    pub(crate) fn refresh_rex_tailnet_peers(&self) {
        self.rex_peers_loading.set(true);
        if !self.ask(Call::RexTailnetPeers {}) {
            self.rex_peers_loading.set(false);
        }
    }

    pub(crate) fn rex_shown(&self) -> bool {
        self.settings.with(|s| s.as_ref().is_some_and(|st| !st.rex_hosts.is_empty()))
    }

    pub(crate) fn rex_blocked_count(&self) -> usize {
        self.settings.with(|s| {
            s.as_ref().map_or(0, |st| st.rex_hosts.iter().filter(|h| h.enabled).map(|h| h.blocked_count).sum())
        })
    }

    pub(crate) fn rex_statuses(&self) -> Vec<icebow_proto::RexHostStatus> {
        self.settings.with(|s| s.as_ref().map(|st| st.rex_hosts.clone()).unwrap_or_default())
    }

    pub(crate) fn rex_magic_dns_suffix(&self) -> Option<String> {
        self.settings.with(|s| s.as_ref().and_then(magic_dns_suffix_from_settings))
    }

    pub(crate) fn rex_magic_dns_suffix_untracked(&self) -> Option<String> {
        self.settings.with_untracked(|s| s.as_ref().and_then(magic_dns_suffix_from_settings))
    }

    pub(crate) fn rex_cache(&self) -> Signal<RexCache> {
        self.rex
    }

    pub(crate) fn rex_list(&self) -> Signal<Option<icebow_proto::RexListSnapshot>> {
        self.rex_list
    }

    pub(crate) fn rex_refresh_list(&self, host: Option<String>) {
        self.rex.update(|r| {
            r.list_loading = true;
            r.list_error = None;
        });
        if !self.ask(Call::RexList { host }) {
            self.rex.update(|r| {
                r.list_loading = false;
                r.list_error = Some(tr_string("common.host_did_not_hear"));
            });
        }
    }

    pub(crate) fn rex_read_pane(&self, host: String, session: String, block: String, lines: Option<usize>) {
        let key = (host.clone(), session.clone(), block.clone());
        self.rex.update(|r| {
            if r.pane_target.as_ref() != Some(&key) {
                r.pane = None;
            }
            r.pane_target = Some(key);
            r.pane_loading = true;
            r.pane_error = None;
        });
        if !self.ask(Call::RexRead { host, session, block: Some(block), lines }) {
            self.rex.update(|r| {
                r.pane_loading = false;
                r.pane_error = Some(tr_string("common.host_did_not_hear"));
            });
        }
    }

    pub(crate) fn rex_watch(&self, target: Option<(String, String, String, Option<usize>)>) {
        let Some((host, session, block, lines)) = target else {
            self.rex_watch_window(None);
            return;
        };
        let blocks = vec![block.clone()];
        self.rex_watch_window(Some((host, session, block, blocks, lines)));
    }

    /// Watches one or more visible Rex terminal blocks inside the active window simultaneously
    /// while keeping already-streamed sibling panes alive without replaying snapshots.
    pub(crate) fn rex_watch_window(&self, target: Option<RexWatchWindowTarget>) {
        self.rex_watch_window_with_refresh(target, false);
    }

    /// Watches one or more visible Rex terminal blocks, optionally forcing a fresh `GHOSTSNP`
    /// snapshot replay (for example when resuming from mobile background where the prior unwatch
    /// frame may have been dropped before iOS suspended the socket).
    pub(crate) fn rex_watch_window_with_refresh(&self, target: Option<RexWatchWindowTarget>, force_refresh: bool) {
        let Some((host, session, focused_block, mut blocks, lines)) = target else {
            let was_live = self.rex.with_untracked(|r| r.pane_live);
            let changed = self.rex_feed.with(|feed| feed.set_targets(None, &[], false));
            if self.rex_stream_ready.get_untracked() {
                self.rex_stream_ready.set(false);
            }
            if self.rex_stream_unsupported.get_untracked() {
                self.rex_stream_unsupported.set(false);
            }
            if changed {
                self.rex_stream_state_rev.update(|n| *n = n.wrapping_add(1));
            }
            if !was_live {
                return;
            }
            let sent = self.ask(Call::RexWatch {
                host: None,
                session: None,
                block: None,
                blocks: Vec::new(),
                lines: None,
                vt_only: false,
                cols: None,
                rows: None,
                update_viewport: false,
                force_refresh: false,
            });
            let mobile_backgrounding = !is_desktop() && untracked(lifecycle) == Lifecycle::Background;
            self.rex.update(|r| {
                r.pane_live = false;
                r.watched_keys.clear();
                r.unwatch_may_have_dropped = !sent || mobile_backgrounding;
            });
            return;
        };
        if !blocks.iter().any(|b| b == &focused_block) {
            blocks.insert(0, focused_block.clone());
        }
        let primary_key = (host.clone(), session.clone(), focused_block.clone());
        let watched_keys: Vec<(String, String, String)> =
            blocks.iter().map(|b| (host.clone(), session.clone(), b.clone())).collect();
        let (already_same, unwatch_dropped) = self.rex.with_untracked(|r| {
            let same = r.pane_live && r.pane_target.as_ref() == Some(&primary_key) && r.watched_keys == watched_keys;
            (same, r.unwatch_may_have_dropped)
        });
        let effective_refresh = force_refresh || unwatch_dropped;
        if already_same && !effective_refresh {
            return;
        }
        if unwatch_dropped {
            self.rex.update(|r| r.unwatch_may_have_dropped = false);
        }
        self.start_rex_watch(host, session, focused_block, blocks, lines, effective_refresh);
    }

    /// Re-subscribes the currently watched Rex panes with a fresh snapshot after mobile wake,
    /// OS sleep recovery, or `ClientTsnet` network rebinding so a live connection whose prior
    /// watch raced with suspension never leaves the active tab blank.
    pub(crate) fn rex_resync_watch(&self) {
        if !untracked(|| self.connected()) {
            return;
        }
        let active = self.rex.with_untracked(|r| {
            if !r.pane_live {
                return None;
            }
            let (host, session, block) = r.pane_target.clone()?;
            let mut blocks: Vec<String> = r
                .watched_keys
                .iter()
                .filter(|(h, s, _)| (h == &host || h.eq_ignore_ascii_case(&host)) && s == &session)
                .map(|(_, _, b)| b.clone())
                .collect();
            if !blocks.iter().any(|b| b == &block) {
                blocks.insert(0, block.clone());
            }
            Some((host, session, block, blocks))
        });
        let Some((host, session, block, blocks)) = active else {
            return;
        };
        self.rex.update(|r| r.unwatch_may_have_dropped = false);
        self.start_rex_watch(host, session, block, blocks, Some(120), true);
    }

    /// Forces a fresh `rex.watch` stream + metadata read for the active Rex pane (e.g. Refresh button).
    pub(crate) fn rex_refresh_stream(&self, host: String, session: String, block: String, lines: Option<usize>) {
        let mut blocks: Vec<String> = self.rex.with_untracked(|r| {
            r.watched_keys
                .iter()
                .filter(|(h, s, _)| (h == &host || h.eq_ignore_ascii_case(&host)) && s == &session)
                .map(|(_, _, b)| b.clone())
                .collect()
        });
        if !blocks.iter().any(|b| b == &block) {
            blocks.insert(0, block.clone());
        }
        self.rex_stream_ready.set(false);
        self.rex_stream_unsupported.set(false);
        self.start_rex_watch(host, session, block, blocks, lines, true);
    }

    fn start_rex_watch(
        &self,
        host: String,
        session: String,
        block: String,
        blocks: Vec<String>,
        lines: Option<usize>,
        force_refresh: bool,
    ) {
        let key = (host.clone(), session.clone(), block.clone());
        let watched_keys: Vec<(String, String, String)> =
            blocks.iter().map(|b| (host.clone(), session.clone(), b.clone())).collect();
        let app_active = untracked(|| lifecycle() == Lifecycle::Active);
        let (changed, known_viewport, initial_resizes, (active_ready, active_unsupported)) =
            self.rex_feed.with(|feed| {
                let mut changed = feed.set_targets(Some(key.clone()), &watched_keys, force_refresh);
                let vp = feed.viewport_size_for(&key);
                let initial_resizes = if force_refresh {
                    let claim = feed.claim_size(&key);
                    changed |= claim.state_changed;
                    claim.resize.into_iter().map(|sz| (key.clone(), sz)).collect()
                } else if app_active {
                    // Only claim the primary active pane here; `watched_keys` may also include
                    // pre-watched offscreen pager neighbors that must stay passive until shown.
                    let batch = feed.claim_unattempted_for(std::slice::from_ref(&key));
                    changed |= batch.state_changed;
                    batch.resizes
                } else {
                    Vec::new()
                };
                (changed, vp, initial_resizes, feed.active_stream_flags())
            });
        if self.rex_stream_ready.get_untracked() != active_ready {
            self.rex_stream_ready.set(active_ready);
        }
        if self.rex_stream_unsupported.get_untracked() != active_unsupported {
            self.rex_stream_unsupported.set(active_unsupported);
        }
        if changed {
            self.rex_stream_state_rev.update(|n| *n = n.wrapping_add(1));
        }
        self.rex_text_rev.update(|n| *n = n.wrapping_add(1));

        self.rex.update(|r| {
            let cached = r.panes.get(&key).cloned();
            let switched = r.pane_target.as_ref() != Some(&key);
            if switched || force_refresh {
                r.pane = cached;
            }
            r.pane_target = Some(key.clone());
            r.watched_keys = watched_keys;
            r.pane_loading = r.pane.is_none();
            r.pane_error = r.pane_errors.get(&key).cloned();
            r.pane_exited = r.pane_exited_keys.contains(&key);
            r.pane_live = true;
        });
        let vt_only = !crate::terminal::supports_snapshot();
        let (cols, rows) = known_viewport.map_or((None, None), |(c, r)| (Some(c), Some(r)));
        if !self.ask(Call::RexWatch {
            host: Some(host),
            session: Some(session),
            block: Some(block),
            blocks,
            lines,
            vt_only,
            cols,
            rows,
            update_viewport: false,
            force_refresh,
        }) {
            self.rex.update(|r| {
                r.pane_live = false;
                r.pane_loading = false;
                r.pane_error = Some(tr_string("common.host_did_not_hear"));
            });
        } else {
            for (rkey, (cols, rows)) in initial_resizes {
                self.rex_resize(rkey.0, rkey.1, rkey.2, cols, rows);
            }
        }
    }

    pub(super) fn rex_feed_signals(&self) -> feed::RexFeedSignals {
        feed::RexFeedSignals {
            ready: self.rex_stream_ready,
            unsupported: self.rex_stream_unsupported,
            stream_state_rev: self.rex_stream_state_rev,
            text_rev: self.rex_text_rev,
        }
    }

    pub(crate) fn rex_mount_terminal(&self, key: (String, String, String), terminal: RemoteTerminal) -> u64 {
        self.rex_feed.with(|feed| feed.mount(key, terminal))
    }

    pub(crate) fn rex_unmount_terminal(&self, mount_id: u64) {
        self.rex_feed.with(|feed| feed.unmount(mount_id));
    }

    pub(crate) fn rex_terminal_sized_with_claim(
        &self,
        mount_id: u64,
        key: &(String, String, String),
        cols: u16,
        rows: u16,
        can_claim: bool,
    ) {
        let signals = self.rex_feed_signals();
        let outcome = self.rex_feed.with(|feed| feed.sized_with_claim(mount_id, cols, rows, can_claim));
        outcome.signals.apply(signals);
        if outcome.needs_refresh {
            let target = self
                .rex
                .with_untracked(|r| {
                    r.pane_target
                        .as_ref()
                        .filter(|(h, s, _)| (h == &key.0 || h.eq_ignore_ascii_case(&key.0)) && s == &key.1)
                        .cloned()
                })
                .unwrap_or_else(|| key.clone());
            self.rex_refresh_stream(target.0.clone(), target.1.clone(), target.2.clone(), None);
            if outcome.resized && target != *key {
                self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
            }
            return;
        }
        if outcome.resized {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        } else if outcome.viewport_changed
            && cols > 0
            && rows > 0
            && self.rex.with_untracked(|r| r.pane_live && r.watched_keys.contains(key))
        {
            let _ = self.ask(Call::RexWatch {
                host: Some(key.0.clone()),
                session: Some(key.1.clone()),
                block: Some(key.2.clone()),
                blocks: Vec::new(),
                lines: None,
                vt_only: !crate::terminal::supports_snapshot(),
                cols: Some(cols),
                rows: Some(rows),
                update_viewport: true,
                force_refresh: false,
            });
        }
    }

    /// Claims PTY sizing for a Rex terminal when the user focuses, foregrounds, types, or taps
    /// Fit, sending `Call::RexResize` only if the viewport size differs from the server's grid.
    pub(crate) fn rex_claim_size(&self, key: &(String, String, String)) {
        let outcome = self.rex_feed.with(|feed| feed.claim_size(key));
        if outcome.state_changed {
            self.rex_stream_state_rev.update(|n| *n = n.wrapping_add(1));
        }
        if let Some((cols, rows)) = outcome.resize {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        }
    }

    #[cfg(test)]
    pub(crate) fn rex_test_write(&self, key: &(String, String, String), bytes: &[u8]) -> bool {
        self.rex_feed.with(|feed| feed.test_write(key, bytes))
    }

    #[cfg(test)]
    pub(crate) fn rex_viewport_size_for(&self, key: &(String, String, String)) -> Option<(u16, u16)> {
        self.rex_feed.with(|feed| feed.viewport_size_for(key))
    }

    pub(crate) fn rex_size_mismatch_for(&self, key: &(String, String, String)) -> Option<feed::RexSizeMismatch> {
        let _ = self.rex_stream_state_rev.get();
        self.rex_feed.with(|feed| feed.size_mismatch_for(key))
    }

    pub(crate) fn rex_stream_ready_for(&self, key: &(String, String, String)) -> bool {
        let _ = self.rex_stream_state_rev.get();
        self.rex_feed.with(|feed| feed.is_ready(key))
    }

    pub(crate) fn rex_stream_unsupported_for(&self, key: &(String, String, String)) -> bool {
        let _ = self.rex_stream_state_rev.get();
        self.rex_feed.with(|feed| feed.is_unsupported(key))
    }

    pub(crate) fn rex_terminal_text_for(&self, key: &(String, String, String)) -> Option<String> {
        self.rex_feed.with(|feed| feed.terminal_text_for(key))
    }

    pub(crate) fn rex_terminal_tail_text_for(
        &self,
        key: &(String, String, String),
        max_lines: usize,
    ) -> Option<String> {
        self.rex_feed.with(|feed| feed.terminal_tail_text_for(key, max_lines))
    }

    pub(crate) fn rex_text_rev(&self) -> u64 {
        self.rex_text_rev.get()
    }

    pub(crate) fn rex_write(&self, host: String, session: String, block: String, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let _ = self.ask(Call::RexWrite { host, session, block, data: Bytes(data) });
    }

    /// Submits a composed text reply to a Rex terminal block via `Call::RexSend` (which wraps
    /// multiline text in bracketed paste and pauses briefly before pressing Enter so TUI coding
    /// agents submit cleanly).
    pub(crate) fn rex_send(&self, host: String, session: String, block: String, message: String) {
        if message.trim().is_empty() {
            return;
        }
        if !self.ask(Call::RexSend {
            host,
            session,
            block: Some(block),
            message,
            submit: true,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_resize(&self, host: String, session: String, block: String, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let _ = self.ask(Call::RexResize { host, session, block, cols, rows });
    }

    pub(crate) fn rex_add_pane(
        &self,
        host: String,
        session: String,
        anchor_block: Option<String>,
        cwd: Option<String>,
        mode: RexAddMode,
    ) {
        let intent_id = self.rex_pending_ops.with(|pending| {
            pending.push_add_intent(host.clone(), session.clone(), anchor_block.clone(), cwd.clone(), mode, unix_ms())
        });
        self.rex.update(|r| r.adding_pane = true);
        if !self.ask(Call::RexAddPane { host, session, anchor_block, cwd, mode }) {
            self.rex_pending_ops.with(|pending| pending.remove_add_intent(intent_id));
            self.rex.update(|r| r.adding_pane = false);
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Synchronously splices a newly added Rex split or window into the cached `rex_list` before
    /// selection switches to `added.block_id`, preventing a temporary title/layout desync while the
    /// background `RexList` refresh completes.
    pub(super) fn apply_added_rex_pane(&self, added: &mut icebow_proto::RexStartOutcome) {
        if added.block_label.trim().is_empty() || added.block_label == added.block_id {
            added.block_label = "shell".to_owned();
        }
        let host_key = if added.host_id.is_empty() { added.host.clone() } else { added.host_id.clone() };
        let now = unix_ms();
        let intent = self
            .rex_pending_ops
            .with(|pending| pending.take_add_intent(&added.host_id, &added.host, &added.session_id, now));
        let Some(intent) = intent else {
            return;
        };
        let mode = added.add_mode.unwrap_or(intent.mode);
        let mut applied = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| {
                    same_host_key(&h.id, &host_key)
                        || same_host_key(&h.label, &added.host)
                        || same_host_key(&h.id, &intent.host)
                })
            {
                applied = apply_add_pane_to_host(
                    h,
                    &added.session_id,
                    &added.block_id,
                    &added.block_label,
                    intent.anchor_block.as_deref(),
                    intent.cwd.as_deref(),
                    mode,
                );
            }
        });
        if applied {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host_key,
                    added.session_id.clone(),
                    now,
                    PendingRexOp::AddPane {
                        block_id: added.block_id.clone(),
                        block_label: added.block_label.clone(),
                        anchor_block: intent.anchor_block,
                        cwd: intent.cwd,
                        mode,
                    },
                );
            });
        }
    }

    /// Keeps recently committed Rex layout/layer/close actions from snapping back when an older
    /// `RexList` refresh arrives from `icebowd` before the round-trip completes, and flushes any
    /// follow-up edits made while a freshly floated pane still carried a synthetic `pending-float-*` ID.
    pub(super) fn apply_pending_rex_ops(&self, list: &mut RexListSnapshot) {
        let follow_ups = self.rex_pending_ops.with(|pending| pending.reconcile(list, unix_ms()));
        for call in follow_ups {
            let _ = self.ask(call);
        }
    }

    /// Optimistically resizes a split divider locally and optionally commits `Call::RexResizeSplit`
    /// to the Rex server.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rex_resize_split(
        &self,
        host: String,
        session: String,
        before_block: String,
        after_block: String,
        direction: RexSplitDirection,
        ratio: f32,
        commit: bool,
    ) {
        let ratio = ratio.clamp(0.10, 0.90);
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(ref mut layout) = win.layout
                        && layout_resize_split(layout, &before_block, &after_block, direction, ratio)
                    {
                        break;
                    }
                }
            }
        });
        if commit {
            let op_id = self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::ResizeSplit {
                        before_block: before_block.clone(),
                        after_block: after_block.clone(),
                        direction,
                        ratio,
                    },
                )
            });
            if !self.ask(Call::RexResizeSplit { host, session, before_block, after_block, direction, ratio }) {
                self.rex_pending_ops.with(|pending| pending.remove(op_id));
                self.say(tr("common.host_did_not_hear"));
                self.rex_refresh_list(None);
            }
        }
    }

    /// Optimistically moves a pane (tiled or floating) beside a tiled anchor pane and commits `Call::RexMovePane`.
    pub(crate) fn rex_move_pane(
        &self,
        host: String,
        session: String,
        block: String,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    ) {
        if block == anchor_block {
            return;
        }
        let mut moved = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if apply_move_pane_to_window(win, &block, &anchor_block, direction, side) {
                        moved = true;
                        break;
                    }
                }
            }
        });
        let op_id = moved.then(|| {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::MovePane {
                        block: block.clone(),
                        anchor_block: anchor_block.clone(),
                        direction,
                        side,
                    },
                )
            })
        });
        if !self.ask(Call::RexMovePane { host, session, block, anchor_block, direction, side }) {
            if let Some(id) = op_id {
                self.rex_pending_ops.with(|pending| pending.remove(id));
            }
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically swaps two panes in place and commits `Call::RexSwapPanes`.
    pub(crate) fn rex_swap_panes(&self, host: String, session: String, block: String, other_block: String) {
        if block == other_block {
            return;
        }
        let mut expected_indices = None;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(ref mut layout) = win.layout
                        && layout_contains(layout, &block)
                        && layout_contains(layout, &other_block)
                    {
                        layout_swap_blocks(layout, &block, &other_block);
                        expected_indices = layout_pair_indices(layout, &block, &other_block);
                        rebuild_window_block_ids(win);
                        break;
                    }
                }
            }
        });
        let op_id = expected_indices.map(|expected_indices| {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::SwapPanes {
                        block: block.clone(),
                        other_block: other_block.clone(),
                        expected_indices,
                    },
                )
            })
        });
        if !self.ask(Call::RexSwapPanes { host, session, block, other_block }) {
            if let Some(id) = op_id {
                self.rex_pending_ops.with(|pending| pending.remove(id));
            }
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically zooms or restores a split pane and commits `Call::RexZoomPane`.
    pub(crate) fn rex_zoom_pane(&self, host: String, session: String, block: String, zoom: Option<bool>) {
        let mut resolved_zoom: Option<Option<String>> = None;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                && let Some(win) = s.windows.iter_mut().find(|w| w.block_ids.iter().any(|b| b == &block))
            {
                let next_zoom = match zoom {
                    Some(true) => Some(block.clone()),
                    Some(false) => None,
                    None => {
                        if win.zoomed_block_id.as_deref() == Some(block.as_str()) {
                            None
                        } else {
                            Some(block.clone())
                        }
                    }
                };
                win.zoomed_block_id = next_zoom.clone();
                win.focused_block_id = Some(block.clone());
                s.active_window_id = Some(win.window_id.clone());
                resolved_zoom = Some(next_zoom);
            }
        });
        let op_id = resolved_zoom.map(|zoomed| {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::ZoomPane { block: block.clone(), zoomed },
                )
            })
        });
        if !self.ask(Call::RexZoomPane { host, session, block, zoom }) {
            if let Some(id) = op_id {
                self.rex_pending_ops.with(|pending| pending.remove(id));
            }
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically floats a tiled pane into a floating layer and commits `Call::RexFloatPane`.
    pub(crate) fn rex_float_pane(&self, host: String, session: String, block: String, bounds: [f32; 4]) {
        let bounds = clamp_floating_bounds(bounds);
        let mut floated = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if apply_float_pane_to_window(win, &block, bounds, false) {
                        s.active_window_id = Some(win.window_id.clone());
                        floated = true;
                        break;
                    }
                }
            }
        });
        if !floated {
            return;
        }
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::FloatPane {
                    block: block.clone(),
                    bounds,
                    minimized: false,
                    dirty_bounds: false,
                    dirty_minimized: None,
                    dirty_raised: false,
                },
            )
        });
        if !self.ask(Call::RexFloatPane { host, session, block, bounds }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically moves/resizes a floating layer locally and optionally commits `Call::RexResizeLayer`.
    pub(crate) fn rex_resize_layer(
        &self,
        host: String,
        session: String,
        layer_id: String,
        bounds: [f32; 4],
        commit: bool,
    ) {
        let bounds = clamp_floating_bounds(bounds);
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(layer) = win.floating_layers.iter_mut().find(|l| l.layer_id == layer_id) {
                        layer.bounds = bounds;
                        break;
                    }
                }
            }
        });
        if commit {
            if let Some(block) = pending_float_block(&layer_id) {
                self.rex_pending_ops.with(|pending| {
                    pending.update_pending_float_bounds(&host, &session, block, bounds, unix_ms());
                });
                return;
            }
            let op_id = self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::ResizeLayer { layer_id: layer_id.clone(), bounds },
                )
            });
            if !self.ask(Call::RexResizeLayer { host, session, layer_id, bounds }) {
                self.rex_pending_ops.with(|pending| pending.remove(op_id));
                self.say(tr("common.host_did_not_hear"));
                self.rex_refresh_list(None);
            }
        }
    }

    /// Optimistically raises a floating layer to the front of its window and commits `Call::RexRaiseLayer`.
    /// No-ops when the layer is already topmost so dragging does not trigger a redundant layout
    /// update or stale `RexList` round-trip.
    pub(crate) fn rex_raise_layer(&self, host: String, session: String, layer_id: String) {
        let needs_raise = self.rex_list.with_untracked(|list| {
            list.as_ref()
                .and_then(|list| list.hosts.iter().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host)))
                .and_then(|h| h.sessions.iter().find(|s| s.session_id == session))
                .is_some_and(|s| {
                    s.windows.iter().any(|win| {
                        win.floating_layers
                            .iter()
                            .position(|l| l.layer_id == layer_id)
                            .is_some_and(|pos| pos + 1 < win.floating_layers.len())
                    })
                })
        });
        if !needs_raise {
            return;
        }
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(pos) = win.floating_layers.iter().position(|l| l.layer_id == layer_id) {
                        let layer = win.floating_layers.remove(pos);
                        win.floating_layers.push(layer);
                        break;
                    }
                }
            }
        });
        if let Some(block) = pending_float_block(&layer_id) {
            self.rex_pending_ops.with(|pending| {
                pending.update_pending_float_raised(&host, &session, block, unix_ms());
            });
            return;
        }
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::RaiseLayer { layer_id: layer_id.clone() },
            )
        });
        if !self.ask(Call::RexRaiseLayer { host, session, layer_id }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
        }
    }

    /// Optimistically minimizes or restores a floating layer and commits `Call::RexSetLayerState`.
    pub(crate) fn rex_set_layer_state(
        &self,
        host: String,
        session: String,
        layer_id: String,
        minimized: bool,
        focus: bool,
    ) {
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if apply_set_layer_state_to_window(win, &layer_id, minimized, focus) {
                        break;
                    }
                }
            }
        });
        if let Some(block) = pending_float_block(&layer_id) {
            self.rex_pending_ops.with(|pending| {
                pending.update_pending_float_state(&host, &session, block, minimized, focus, unix_ms());
            });
            return;
        }
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::SetLayerState { layer_id: layer_id.clone(), minimized, focus },
            )
        });
        if !self.ask(Call::RexSetLayerState { host, session, layer_id, minimized, focus }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Syncs focused pane/window state with the Rex server (`session.focus_block`).
    pub(crate) fn rex_focus_pane(&self, host: String, session: String, block: String) {
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                && let Some(win) = s.windows.iter_mut().find(|w| w.block_ids.iter().any(|b| b == &block))
            {
                win.focused_block_id = Some(block.clone());
                let is_floating = win.floating_layers.iter().any(|l| l.block_ids.iter().any(|b| b == &block));
                if !is_floating && win.zoomed_block_id.as_deref().is_some_and(|z| z != block) {
                    win.zoomed_block_id = None;
                }
                if let Some(pos) =
                    win.floating_layers.iter().position(|l| !l.minimized && l.block_ids.iter().any(|b| b == &block))
                {
                    let layer = win.floating_layers.remove(pos);
                    win.floating_layers.push(layer);
                }
                s.active_window_id = Some(win.window_id.clone());
            }
        });
        let _ = self.ask(Call::RexFocusPane { host, session, block });
    }

    pub(crate) fn rex_close_pane(&self, host: String, session: String, block: String) {
        // Optimistically remove the block from cached list & window layout so the pane closes immediately.
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
            {
                apply_close_pane_to_host(h, &session, &block);
            }
        });
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(host.clone(), session.clone(), unix_ms(), PendingRexOp::ClosePane { block: block.clone() })
        });
        if !self.ask(Call::RexClosePane { host, session, block }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_close_window(&self, host: String, session: String, window: String) {
        if let Some(block_id) = pending_window_block(&window) {
            self.rex_close_pane(host, session, block_id.to_owned());
            return;
        }
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
            {
                apply_close_window_to_host(h, &session, &window);
            }
        });
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::CloseWindow { window_id: window.clone() },
            )
        });
        if !self.ask(Call::RexCloseWindow { host, session, window }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_rename_session(&self, host: String, session: String, label: String) {
        let trimmed = label.trim().to_owned();
        if !trimmed.is_empty() {
            self.rex_list.update(|list| {
                if let Some(list) = list.as_mut()
                    && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                    && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                {
                    s.label = trimmed.clone();
                }
            });
            self.rex.update(|r| {
                if let Some(pane) = r.pane.as_mut()
                    && (pane.host_id == host || pane.host.eq_ignore_ascii_case(&host))
                    && pane.session_id == session
                {
                    pane.session_label = trimmed.clone();
                }
            });
        }
        if !self.ask(Call::RexRenameSession { host, session, label: trimmed }) {
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_delete_session(&self, host: String, session: String) {
        let mut was_watching = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
            {
                h.sessions.retain(|s| s.session_id != session);
            }
        });
        self.rex.update(|r| {
            let same_host = |h: &str| h == host || h.eq_ignore_ascii_case(&host);
            r.panes.retain(|(h, s, _), _| !(same_host(h) && s == &session));
            r.pane_errors.retain(|(h, s, _), _| !(same_host(h) && s == &session));
            if r.pane
                .as_ref()
                .is_some_and(|p| (p.host_id == host || p.host.eq_ignore_ascii_case(&host)) && p.session_id == session)
            {
                r.pane = None;
            }
            if r.pane_target.as_ref().is_some_and(|(h, s, _)| same_host(h) && s == &session) {
                was_watching = true;
            }
        });
        if was_watching {
            self.rex_watch_window(None);
        }
        if !self.ask(Call::RexDeleteSession { host, session }) {
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_start_pane(
        &self,
        host: String,
        label: Option<String>,
        cwd: Option<String>,
        command: Option<String>,
    ) {
        self.rex.update(|r| {
            r.starting = true;
            r.start_error = None;
        });
        let sent = self.ask(Call::RexStart {
            host,
            label,
            cwd,
            command,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        });
        if !sent {
            self.rex.update(|r| {
                r.starting = false;
                r.start_error = Some(tr_string("common.host_did_not_hear"));
            });
        }
    }
}

fn rex_status_matches_host(status: &icebow_proto::RexHostStatus, host_query: &str) -> bool {
    status.id.eq_ignore_ascii_case(host_query)
        || status.label.eq_ignore_ascii_case(host_query)
        || status.host.eq_ignore_ascii_case(host_query)
}

#[test]
fn rex_pane_gone_only_for_missing_terminal_or_session() {
    assert!(pane_gone("request Rex terminal data ticket: Rex not_found: block not found: block:1", "s", "block:1"));
    assert!(pane_gone("Rex session `s` not found.", "s", "b"));
    assert!(!pane_gone("Rex not_found: ticket expired", "s", "b"));
    assert!(!pane_gone("connection lost", "s", "b"));
}
