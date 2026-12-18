//! Cross-computer LWW shared settings views and mutations for Settings → Instructions.

use std::time::SystemTime;

use icebow_proto::{Instruction, SyncedAgentPrefs, SyncedPiece, SyncedText};
use nsh_core::prelude::*;

use crate::{desk::Desk, host::Host};

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |since| (since.as_millis() as u64).max(1))
}

pub(super) fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1))
}

/// Updates the shared cross-computer agent preferences (`SharedConfig.agents`) and triggers
/// `Call::SyncConfig` push to all connected paired hosts.
pub(super) fn update_agent_prefs(desk: Desk, edit: impl FnOnce(&mut SyncedAgentPrefs)) {
    desk.update_shared_config(|cfg| edit(&mut cfg.agents));
}

/// Asks every known host for its latest settings so cross-device config can reconcile.
pub(super) fn look_all_settings(desk: Desk) {
    for host in untracked(|| desk.hosts()) {
        host.look_settings();
    }
}

/// Preferred paired host for unified cross-computer views (connected local host first, then any
/// connected host, then disconnected local host, then any known host).
pub(super) fn primary_host(desk: Desk) -> Option<Host> {
    desk.own()
        .filter(|h| h.connected())
        .or_else(|| desk.hosts().into_iter().find(|h| h.has_host() && h.connected()))
        .or_else(|| desk.own().filter(|h| h.has_host()))
        .or_else(|| desk.hosts().into_iter().find(|h| h.has_host()))
}

/// Same as [`primary_host`], returning `None` when no paired host is currently connected.
pub(super) fn primary_connected_host(desk: Desk) -> Option<Host> {
    primary_host(desk).filter(|h| h.connected())
}

/// Names of paired remote computers that are currently offline (will catch up on reconnect).
pub(super) fn offline_computers(desk: Desk) -> Vec<SharedString> {
    desk.hosts()
        .into_iter()
        .filter(|host| host.elsewhere() && host.has_host() && !host.connected())
        .map(|host| host.computer_name())
        .collect()
}

/// Unified Icebow instructions list across paired computers (changeable pieces overlaid with
/// LWW synced state; fixed "How Icebow works" pieces taken from the reference host).
pub(super) fn synced_instructions(desk: Desk) -> Vec<Instruction> {
    let base = desk
        .current()
        .settings()
        .map(|s| s.instructions)
        .filter(|list| !list.is_empty())
        .or_else(|| {
            desk.hosts().into_iter().find_map(|h| h.settings().map(|s| s.instructions).filter(|list| !list.is_empty()))
        })
        .unwrap_or_default();
    if base.is_empty() {
        return base;
    }
    let cfg = desk.shared_config();
    base.into_iter()
        .map(|mut piece| {
            if piece.changeable
                && let Some(synced) = cfg.instructions.get(&piece.id)
            {
                piece.yours = synced.yours.clone();
                piece.moved = synced.yours.is_some() && !synced.from.is_empty() && synced.from != piece.icebows;
                piece.off = synced.off;
                piece.deleted = synced.deleted;
            }
            piece
        })
        .collect()
}

/// Unified "Your own words" across paired computers.
pub(super) fn synced_own_words(desk: Desk) -> String {
    let cfg = desk.shared_config();
    let has_synced = cfg.own_words.updated_ms > 0
        || !cfg.own_words.text.is_empty()
        || desk.hosts().iter().any(|h| h.shared_config().is_some());
    if has_synced {
        return cfg.own_words.text;
    }
    desk.current().settings().map(|s| s.own_words).unwrap_or_default()
}

/// Saves replacement words (or resets to Icebow's words / off) for an instruction piece across computers.
pub(super) fn set_synced_instruction_words(desk: Desk, id: &str, words: String) {
    let icebows = untracked(|| {
        synced_instructions(desk)
            .into_iter()
            .find(|piece| piece.id == id)
            .map(|piece| piece.icebows)
            .unwrap_or_default()
    });
    let trimmed = words.trim();
    desk.update_shared_config(|cfg| {
        let prev = cfg.instructions.get(id).map_or(0, |p| p.updated_ms);
        let next = if trimmed.is_empty() {
            SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: true, deleted: false }
        } else if trimmed == icebows {
            SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: false, deleted: false }
        } else {
            SyncedPiece {
                updated_ms: bump_ms(prev),
                yours: Some(words.clone()),
                from: icebows.clone(),
                off: false,
                deleted: false,
            }
        };
        cfg.instructions.insert(id.to_owned(), next);
    });
}

/// Turns an instruction piece on or off across computers.
pub(super) fn set_synced_instruction_off(desk: Desk, id: &str, off: bool) {
    desk.update_shared_config(|cfg| {
        let entry = cfg.instructions.entry(id.to_owned()).or_default();
        entry.off = off;
        entry.updated_ms = bump_ms(entry.updated_ms);
    });
}

/// Removes or restores an instruction template (`"*"` restores all removed templates) across computers.
pub(super) fn set_synced_instruction_deleted(desk: Desk, id: &str, deleted: bool) {
    desk.update_shared_config(|cfg| {
        if !deleted && id == "*" {
            for entry in cfg.instructions.values_mut() {
                if entry.deleted {
                    entry.deleted = false;
                    entry.off = false;
                    entry.yours = None;
                    entry.from.clear();
                    entry.updated_ms = bump_ms(entry.updated_ms);
                }
            }
            return;
        }
        let entry = cfg.instructions.entry(id.to_owned()).or_default();
        if deleted {
            entry.deleted = true;
        } else {
            entry.deleted = false;
            entry.off = false;
            entry.yours = None;
            entry.from.clear();
        }
        entry.updated_ms = bump_ms(entry.updated_ms);
    });
}

/// Saves "Your own words" across computers.
pub(super) fn set_synced_own_words(desk: Desk, words: String) {
    desk.update_shared_config(|cfg| {
        let prev = cfg.own_words.updated_ms;
        cfg.own_words = SyncedText { updated_ms: bump_ms(prev), text: words.clone() };
    });
}
