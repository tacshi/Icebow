//! Cross-computer LWW shared configuration sync: synced agents, @role definitions,
//! instructions, and own words.

use std::{path::Path, time::SystemTime};

use alton_proto::{
    AgentOffer, Instruction, RoleOffer, RoleSpec, RoleSyncEntry, SharedConfig, SyncedPiece, SyncedText,
    built_in_role_templates, is_effort_option, is_model_option, resolve_option_display_name, valid_role_handle,
};
use nsh_core::prelude::*;

use super::Desk;
use crate::host::{Host, off_thread};

const SHARED_CONFIG_FILE: &str = "shared_config.json";

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |since| (since.as_millis() as u64).max(1))
}

fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1))
}

pub(super) fn load_shared_config(home: &Path) -> SharedConfig {
    std::fs::read_to_string(home.join(SHARED_CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<SharedConfig>(&text).ok())
        .unwrap_or_default()
}

fn save_shared_config(home: &Path, config: &SharedConfig) {
    let _ = std::fs::create_dir_all(home);
    if let Ok(body) = serde_json::to_string_pretty(config) {
        let tmp = home.join(format!("{SHARED_CONFIG_FILE}.tmp"));
        if std::fs::write(&tmp, format!("{body}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, home.join(SHARED_CONFIG_FILE));
        }
    }
}

fn normalize_role_spec(handle: &str, mut spec: RoleSpec) -> RoleSpec {
    if spec.label.trim().is_empty() {
        let mut chars = handle.chars();
        spec.label = match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => handle.to_owned(),
        };
    } else {
        spec.label = spec.label.trim().to_owned();
    }
    spec.agent = spec.agent.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty());
    if spec.agent.is_some() {
        spec.model = spec.model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        spec.effort = spec.effort.map(|e| e.trim().to_owned()).filter(|e| !e.is_empty());
    } else {
        spec.model = None;
        spec.effort = None;
    }
    spec
}


impl Desk {
    pub(super) fn persist_shared_config(&self, config: SharedConfig) {
        let home = self.home.with(|home| home.clone());
        self.owner.run(|| drop(spawn(async move { off_thread(move || save_shared_config(&home, &config)).await })));
    }

    fn mutate_shared_config(&self, edit: impl FnOnce(&mut SharedConfig)) {
        let mut next = self.shared_config.get_untracked();
        edit(&mut next);
        self.shared_config.set(next.clone());
        self.persist_shared_config(next);
    }

    /// Asks every known host for its latest settings so cross-device config can reconcile.
    pub(crate) fn look_all_settings(&self) {
        for host in self.hosts.get_untracked() {
            host.look_settings();
        }
    }

    /// Names of paired remote computers that are currently offline (will catch up on reconnect).
    pub(crate) fn offline_computers(&self) -> Vec<SharedString> {
        self.hosts()
            .into_iter()
            .filter(|host| host.elsewhere() && host.has_host() && !host.connected())
            .map(|host| host.computer_name())
            .collect()
    }

    /// Union of installed, enabled agents across all connected computers, paired with the names of
    /// computers that have each agent available and total connected computers.
    pub(crate) fn synced_agents(&self) -> (Vec<(AgentOffer, Vec<SharedString>)>, usize) {
        let connected: Vec<Host> = self.hosts().into_iter().filter(Host::connected).collect();
        let total = connected.len();
        let mut by_id: Vec<(AgentOffer, Vec<SharedString>)> = Vec::new();
        for host in connected {
            let computer = host.computer_name();
            for offer in host.agents().into_iter().filter(|a| a.found && !a.disabled) {
                if let Some((existing, where_at)) = by_id.iter_mut().find(|(existing, _)| existing.id == offer.id) {
                    if !where_at.contains(&computer) {
                        where_at.push(computer.clone());
                    }
                    if existing.options.is_empty() && !offer.options.is_empty() {
                        existing.options = offer.options;
                    } else {
                        for opt in offer.options {
                            match existing.options.iter_mut().find(|e| e.id == opt.id) {
                                Some(cur) if cur.choices.len() < opt.choices.len() => *cur = opt,
                                None => existing.options.push(opt),
                                _ => {}
                            }
                        }
                    }
                } else {
                    by_id.push((offer, vec![computer.clone()]));
                }
            }
        }
        (by_id, total)
    }

    /// Unified `@role` list across paired computers, resolved against available agents.
    pub(crate) fn synced_roles(&self) -> Vec<RoleOffer> {
        let cfg = self.shared_config.get();
        let has_synced = !cfg.roles.is_empty() || self.hosts().iter().any(|h| h.shared_config().is_some());
        if !has_synced {
            return self.current().roles();
        }
        let (agents, _) = self.synced_agents();
        cfg.roles
            .into_iter()
            .filter_map(|(handle, entry)| {
                let spec = entry.spec?;
                let (agent_name, ready, model_name, effort_name) = match spec
                    .agent
                    .as_deref()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                {
                    Some(choice) => {
                        match agents
                            .iter()
                            .find(|(offer, _)| offer.id == choice || offer.name.eq_ignore_ascii_case(choice))
                        {
                            Some((offer, _)) => (
                                offer.name.clone(),
                                true,
                                resolve_option_display_name(&offer.options, is_model_option, spec.model.as_deref()),
                                resolve_option_display_name(&offer.options, is_effort_option, spec.effort.as_deref()),
                            ),
                            None => (
                                choice.to_owned(),
                                false,
                                spec.model.clone().unwrap_or_default(),
                                spec.effort.clone().unwrap_or_default(),
                            ),
                        }
                    }
                    None => (String::new(), false, String::new(), String::new()),
                };
                Some(RoleOffer {
                    handle,
                    label: spec.label,
                    agent: spec.agent,
                    agent_name,
                    model: spec.model,
                    model_name,
                    effort: spec.effort,
                    effort_name,
                    ready,
                    access: spec.access,
                    context_mode: spec.context_mode,
                    system_prompt: spec.system_prompt,
                    default_ask: spec.default_ask,
                    disabled_tools: spec.disabled_tools,
                    hooks: spec.hooks,
                })
            })
            .collect()
    }

    /// Saves or deletes (`spec: None`) a `@role` across all paired computers via LWW sync.
    pub(crate) fn save_synced_role(&self, handle: &str, spec: Option<RoleSpec>) {
        let handle = handle.trim().to_ascii_lowercase();
        if !valid_role_handle(&handle) {
            return;
        }
        let normalized = spec.map(|s| normalize_role_spec(&handle, s));
        self.mutate_shared_config(|cfg| {
            let prev = cfg.roles.get(&handle).map_or(0, |e| e.updated_ms);
            cfg.roles.insert(handle.clone(), RoleSyncEntry { updated_ms: bump_ms(prev), spec: normalized.clone() });
        });
    }

    /// Restores built-in role templates across all paired computers via LWW sync.
    pub(crate) fn restore_default_synced_roles(&self) {
        self.mutate_shared_config(|cfg| {
            for (handle, mut template) in built_in_role_templates() {
                if let Some(existing) = cfg.roles.get(&handle).and_then(|e| e.spec.as_ref())
                    && existing.agent.is_some()
                {
                    template.agent = existing.agent.clone();
                    template.model = existing.model.clone();
                    template.effort = existing.effort.clone();
                }
                let prev = cfg.roles.get(&handle).map_or(0, |e| e.updated_ms);
                cfg.roles.insert(handle, RoleSyncEntry { updated_ms: bump_ms(prev), spec: Some(template) });
            }
        });
    }

    /// Unified Alton instructions list across paired computers (changeable pieces overlaid with
    /// LWW synced state; fixed "How Alton works" pieces taken from the reference host).
    pub(crate) fn synced_instructions(&self) -> Vec<Instruction> {
        let base = self
            .current()
            .settings()
            .map(|s| s.instructions)
            .filter(|list| !list.is_empty())
            .or_else(|| {
                self.hosts()
                    .into_iter()
                    .find_map(|h| h.settings().map(|s| s.instructions).filter(|list| !list.is_empty()))
            })
            .unwrap_or_default();
        if base.is_empty() {
            return base;
        }
        let cfg = self.shared_config.get();
        base.into_iter()
            .map(|mut piece| {
                if piece.changeable
                    && let Some(synced) = cfg.instructions.get(&piece.id)
                {
                    piece.yours = synced.yours.clone();
                    piece.moved = synced.yours.is_some() && !synced.from.is_empty() && synced.from != piece.altons;
                    piece.off = synced.off;
                    piece.deleted = synced.deleted;
                }
                piece
            })
            .collect()
    }

    /// Unified "Your own words" across paired computers.
    pub(crate) fn synced_own_words(&self) -> String {
        let cfg = self.shared_config.get();
        let has_synced = cfg.own_words.updated_ms > 0
            || !cfg.own_words.text.is_empty()
            || self.hosts().iter().any(|h| h.shared_config().is_some());
        if has_synced {
            return cfg.own_words.text;
        }
        self.current().settings().map(|s| s.own_words).unwrap_or_default()
    }

    /// Saves replacement words (or resets to Alton's words / off) for an instruction piece across computers.
    pub(crate) fn set_synced_instruction_words(&self, id: &str, words: String) {
        let altons = untracked(|| {
            self.synced_instructions()
                .into_iter()
                .find(|piece| piece.id == id)
                .map(|piece| piece.altons)
                .unwrap_or_default()
        });
        let trimmed = words.trim();
        self.mutate_shared_config(|cfg| {
            let prev = cfg.instructions.get(id).map_or(0, |p| p.updated_ms);
            let next = if trimmed.is_empty() {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: true, deleted: false }
            } else if trimmed == altons {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: false, deleted: false }
            } else {
                SyncedPiece {
                    updated_ms: bump_ms(prev),
                    yours: Some(words.clone()),
                    from: altons.clone(),
                    off: false,
                    deleted: false,
                }
            };
            cfg.instructions.insert(id.to_owned(), next);
        });
    }

    /// Turns an instruction piece on or off across computers.
    pub(crate) fn set_synced_instruction_off(&self, id: &str, off: bool) {
        self.mutate_shared_config(|cfg| {
            let entry = cfg.instructions.entry(id.to_owned()).or_default();
            entry.off = off;
            entry.updated_ms = bump_ms(entry.updated_ms);
        });
    }

    /// Removes or restores an instruction template (`"*"` restores all removed templates) across computers.
    pub(crate) fn set_synced_instruction_deleted(&self, id: &str, deleted: bool) {
        self.mutate_shared_config(|cfg| {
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
    pub(crate) fn set_synced_own_words(&self, words: String) {
        self.mutate_shared_config(|cfg| {
            let prev = cfg.own_words.updated_ms;
            cfg.own_words = SyncedText { updated_ms: bump_ms(prev), text: words.clone() };
        });
    }

}
