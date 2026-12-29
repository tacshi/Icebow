//! The settings that are the same on every computer, as this host keeps them: each with when it was
//! last changed, so that the newest edit wins wherever it was made.

use super::*;

/// Clamps any future-skewed LWW timestamps to `max_ms` so a misconfigured device clock cannot
/// permanently freeze future edits on other devices.
fn clamp_timestamps(config: &mut SharedConfig, max_ms: u64) {
    for piece in config.instructions.values_mut() {
        piece.updated_ms = piece.updated_ms.min(max_ms);
    }
    config.own_words.updated_ms = config.own_words.updated_ms.min(max_ms);
    for words in config
        .scoped_words
        .values_mut()
        .flat_map(|scope| std::iter::once(&mut scope.all_models).chain(scope.models.values_mut()))
    {
        words.updated_ms = words.updated_ms.min(max_ms);
    }
    for forge in config.forges.values_mut() {
        forge.updated_ms = forge.updated_ms.min(max_ms);
    }
    for app in config.oauth_apps.values_mut() {
        app.updated_ms = app.updated_ms.min(max_ms);
    }
    for conn in config.connectors.values_mut() {
        conn.updated_ms = conn.updated_ms.min(max_ms);
    }
    for plugin in config.plugins.values_mut() {
        plugin.updated_ms = plugin.updated_ms.min(max_ms);
        plugin.purged_ms = plugin.purged_ms.min(max_ms);
        for cfg in plugin.config.values_mut() {
            cfg.updated_ms = cfg.updated_ms.min(max_ms);
        }
        for sec in plugin.secrets.values_mut() {
            sec.updated_ms = sec.updated_ms.min(max_ms);
        }
    }
    config.pinned_dock.updated_ms = config.pinned_dock.updated_ms.min(max_ms);
    config.pinned_spells.updated_ms = config.pinned_spells.updated_ms.min(max_ms);
    config.agents.default_agent.updated_ms = config.agents.default_agent.updated_ms.min(max_ms);
    config.agents.auto_failover.updated_ms = config.agents.auto_failover.updated_ms.min(max_ms);
    config.agents.failover_order.updated_ms = config.agents.failover_order.updated_ms.min(max_ms);
    config.agents.compact_at.updated_ms = config.agents.compact_at.updated_ms.min(max_ms);
    config.agents.guardian.updated_ms = config.agents.guardian.updated_ms.min(max_ms);
    for opt in config.agents.options.values_mut() {
        opt.updated_ms = opt.updated_ms.min(max_ms);
    }
    for access in config.agents.team_access.values_mut() {
        access.updated_ms = access.updated_ms.min(max_ms);
    }
    for rex in config.rex_hosts.values_mut() {
        rex.updated_ms = rex.updated_ms.min(max_ms);
    }
}

impl Setup {
    fn read_synced_agent_prefs(s: &Settings<'_>) -> Result<SyncedAgentPrefs> {
        let ts = |key: &str| -> Result<Option<u64>> { Ok(s.get(key)?.and_then(|v| v.parse::<u64>().ok())) };
        let raw_agent = s.get(AGENT)?;
        let synced_agent = s.get(AGENT_SYNCED)?;
        let default_agent = match (raw_agent.as_deref(), synced_agent.as_deref(), ts(AGENT_AT)?) {
            (_, Some(saved), Some(updated_ms)) if !saved.is_empty() && saved != AGENT_CUSTOM => {
                SyncedText { updated_ms, text: saved.to_owned() }
            }
            (Some(AGENT_CUSTOM), _, _) => SyncedText::default(),
            (Some(cur), _, Some(updated_ms)) => SyncedText { updated_ms, text: cur.to_owned() },
            (Some(cur), _, None) if cur != AGENT_AUTO => SyncedText { updated_ms: 1, text: cur.to_owned() },
            (None, _, Some(updated_ms)) => SyncedText { updated_ms, text: AGENT_AUTO.to_owned() },
            _ => SyncedText::default(),
        };
        let failover_on = s.get(AUTO_FAILOVER)?.as_deref() == Some("true");
        let auto_failover = match ts(AUTO_FAILOVER_AT)? {
            Some(updated_ms) => SyncedBool { updated_ms, value: failover_on },
            None if failover_on => SyncedBool { updated_ms: 1, value: true },
            None => SyncedBool::default(),
        };
        let order_items: Vec<String> = s
            .get(FAILOVER_ORDER)?
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let failover_order = match ts(FAILOVER_ORDER_AT)? {
            Some(updated_ms) => SyncedStringList { updated_ms, items: order_items },
            None if !order_items.is_empty() => SyncedStringList { updated_ms: 1, items: order_items },
            None => SyncedStringList::default(),
        };
        let compact_val = s.get(COMPACT_AT)?.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let compact_at = match ts(COMPACT_AT_TS)? {
            Some(updated_ms) => SyncedU64 { updated_ms, value: compact_val },
            None if compact_val > 0 => SyncedU64 { updated_ms: 1, value: compact_val },
            None => SyncedU64::default(),
        };
        let guardian_off = s.get(GUARDIAN)?.as_deref() == Some("false");
        let guardian = match ts(GUARDIAN_AT)? {
            Some(updated_ms) => SyncedBool { updated_ms, value: !guardian_off },
            None if guardian_off => SyncedBool { updated_ms: 1, value: false },
            None => SyncedBool::default(),
        };
        let mut options = BTreeMap::new();
        for (key, value) in s.under(OPTION)? {
            let Some(rest) = key.strip_prefix(OPTION) else { continue };
            if rest.is_empty() || rest.len() > MAX_SYNCED_OPTION_BYTES || value.len() > MAX_SYNCED_OPTION_BYTES {
                continue;
            }
            let updated_ms = ts(&format!("{OPTION_AT}{rest}"))?.unwrap_or(1);
            options.insert(rest.to_owned(), SyncedText { updated_ms, text: value });
        }
        for (key, raw_ts) in s.under(OPTION_AT)? {
            let Some(rest) = key.strip_prefix(OPTION_AT) else { continue };
            if options.contains_key(rest) || rest.is_empty() || rest.len() > MAX_SYNCED_OPTION_BYTES {
                continue;
            }
            if let Ok(updated_ms) = raw_ts.parse::<u64>()
                && updated_ms > 0
            {
                options.insert(rest.to_owned(), SyncedText { updated_ms, text: String::new() });
            }
        }
        let mut team_access = BTreeMap::new();
        for (key, value) in s.under(TEAM_ACCESS)? {
            let Some(rest) = key.strip_prefix(TEAM_ACCESS) else { continue };
            if rest.is_empty() || rest.len() > MAX_SYNCED_OPTION_BYTES || value.len() > MAX_SYNCED_OPTION_BYTES {
                continue;
            }
            let Some(access) = AgentTeamAccess::parse(&value) else { continue };
            let updated_ms = ts(&format!("{TEAM_ACCESS_AT}{rest}"))?.unwrap_or(1);
            team_access.insert(rest.to_owned(), SyncedText { updated_ms, text: access.as_str().to_owned() });
        }
        for (key, raw_ts) in s.under(TEAM_ACCESS_AT)? {
            let Some(rest) = key.strip_prefix(TEAM_ACCESS_AT) else { continue };
            if team_access.contains_key(rest) || rest.is_empty() || rest.len() > MAX_SYNCED_OPTION_BYTES {
                continue;
            }
            if let Ok(updated_ms) = raw_ts.parse::<u64>()
                && updated_ms > 0
            {
                team_access.insert(
                    rest.to_owned(),
                    SyncedText { updated_ms, text: AgentTeamAccess::Allowed.as_str().to_owned() },
                );
            }
        }
        Ok(SyncedAgentPrefs {
            default_agent,
            auto_failover,
            failover_order,
            compact_at,
            guardian,
            options,
            team_access,
        })
    }

    pub(super) fn write_stamped(&self, key: &str, ts_key: &str, value: Option<&str>) -> Result<()> {
        let prev = self.setting(ts_key).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let next = bump_ms(prev);
        Settings::write(&self.shared, |s| {
            match value {
                Some(v) => s.set(key, v)?,
                None => s.unset(key)?,
            }
            s.set(ts_key, &next.to_string())
        })
    }

    /// Builds the full cross-device LWW snapshot for this host (instructions + own_words).
    pub(in crate::host) fn shared_config(&self) -> SharedConfig {
        let (instructions, own_words, scoped_words, pinned_dock, pinned_spells, agents) =
            Settings::read(&self.shared, |s| {
                let mut instructions = BTreeMap::new();
                for id in told::changeable_ids() {
                    let raw_words = s.get(&format!("{INSTRUCTION}{id}"))?;
                    let raw_off = s.get(&format!("{INSTRUCTION_OFF}{id}"))?;
                    let raw_deleted = s.get(&format!("{INSTRUCTION_DELETED}{id}"))?;
                    let raw_at = s.get(&format!("{INSTRUCTION_AT}{id}"))?;
                    if raw_words.is_none() && raw_off.is_none() && raw_deleted.is_none() && raw_at.is_none() {
                        continue;
                    }
                    let (yours, from) = match raw_words.as_deref().and_then(told::decode_changed) {
                        Some((w, f)) => (Some(w), f),
                        None => (None, String::new()),
                    };
                    let off = raw_off.is_some();
                    let deleted = raw_deleted.is_some();
                    let updated_ms = raw_at.as_deref().and_then(|s| s.parse::<u64>().ok()).unwrap_or(1);
                    instructions.insert(id.to_owned(), SyncedPiece { updated_ms, yours, from, off, deleted });
                }

                let own = s.get(OWN_WORDS)?.unwrap_or_default();
                let own_at = s.get(OWN_WORDS_AT)?.and_then(|s| s.parse::<u64>().ok());
                let own_words = match own_at {
                    Some(ts) => SyncedText { updated_ms: ts, text: own },
                    None if !own.is_empty() => SyncedText { updated_ms: 1, text: own },
                    None => SyncedText::default(),
                };
                let mut pinned_items = Vec::new();
                if let Some(raw_pinned) = s.get(PINNED_DOCK)? {
                    for part in raw_pinned.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                        if pinned_items.len() >= MAX_PINNED_DOCK_ITEMS {
                            break;
                        }
                        if !pinned_items.iter().any(|existing: &String| existing == part) {
                            pinned_items.push(part.to_owned());
                        }
                    }
                }
                let pinned_at = s.get(PINNED_DOCK_AT)?.and_then(|v| v.parse::<u64>().ok());
                let pinned_dock = match pinned_at {
                    Some(ts) => SyncedStringList { updated_ms: ts, items: pinned_items },
                    None if !pinned_items.is_empty() => SyncedStringList { updated_ms: 1, items: pinned_items },
                    None => SyncedStringList::default(),
                };
                let spell_items =
                    s.get(PINNED_SPELLS)?.map(|raw| normalize_pinned_spells(raw.split(','))).unwrap_or_default();
                let spells_at = s.get(PINNED_SPELLS_AT)?.and_then(|v| v.parse::<u64>().ok());
                let pinned_spells = match spells_at {
                    Some(ts) => SyncedStringList { updated_ms: ts, items: spell_items },
                    None if !spell_items.is_empty() => SyncedStringList { updated_ms: 1, items: spell_items },
                    None => SyncedStringList::default(),
                };
                let agents = Self::read_synced_agent_prefs(s)?;
                let scoped_words = s
                    .under(SCOPED_WORDS)?
                    .into_iter()
                    .filter_map(|(key, value)| {
                        Some((key.strip_prefix(SCOPED_WORDS)?.to_owned(), serde_json::from_str(&value).ok()?))
                    })
                    .collect();
                Ok((instructions, own_words, scoped_words, pinned_dock, pinned_spells, agents))
            })
            .unwrap_or_default();

        SharedConfig {
            instructions,
            own_words,
            scoped_words,
            forges: self.forges.synced_snapshot(),
            oauth_apps: self.connectors.synced_apps(),
            connectors: self.connectors.synced_accounts(),
            plugins: self.plugins.get().map(|m| m.synced_snapshot()).unwrap_or_default(),
            pinned_dock,
            pinned_spells,
            agents,
            rex_hosts: self.rex.get().map(|r| r.synced_snapshot()).unwrap_or_default(),
        }
    }

    /// Merges incoming portable cross-device config (instructions + own_words) into this host via LWW.
    #[allow(dead_code)]
    pub(in crate::host) fn sync_config(&self, incoming: &SharedConfig) -> Result<()> {
        self.sync_config_with_policy(incoming, true)
    }

    pub(in crate::host) fn sync_config_with_policy(
        &self,
        incoming: &SharedConfig,
        allow_privileged: bool,
    ) -> Result<()> {
        let max_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
            .saturating_add(60_000);
        let mut sanitized = incoming.clone();
        clamp_timestamps(&mut sanitized, max_ms);
        if !allow_privileged && !sanitized.agents.guardian.value {
            sanitized.agents.guardian = SyncedBool::default();
        }
        sanitized.instructions.retain(|_, piece| {
            piece.yours.as_ref().is_none_or(|text| text.chars().count() <= icebow_proto::MAX_TEMPLATE_CHARS)
        });
        let before = self.shared_config();
        let mut merged = before.clone();
        if !merged.merge(&sanitized) {
            return Ok(());
        }

        let mut any_applied = false;

        if merged.instructions != before.instructions
            || merged.own_words != before.own_words
            || merged.scoped_words != before.scoped_words
        {
            any_applied |= Settings::write(&self.shared, |s| {
                let mut wrote = false;
                for (id, piece) in &merged.instructions {
                    if before.instructions.get(id) == Some(piece) {
                        continue;
                    }
                    if told::switchable(id).is_err() {
                        continue;
                    }
                    let words_key = format!("{INSTRUCTION}{id}");
                    let off_key = format!("{INSTRUCTION_OFF}{id}");
                    let del_key = format!("{INSTRUCTION_DELETED}{id}");
                    let at_key = format!("{INSTRUCTION_AT}{id}");
                    match piece.yours.as_deref() {
                        Some(words) => match told::encode_changed(id, words, &piece.from)? {
                            Some(encoded) => s.set(&words_key, &encoded)?,
                            None => s.unset(&words_key)?,
                        },
                        None => s.unset(&words_key)?,
                    }
                    if piece.off {
                        s.set(&off_key, "true")?;
                    } else {
                        s.unset(&off_key)?;
                    }
                    if piece.deleted {
                        s.set(&del_key, "true")?;
                    } else {
                        s.unset(&del_key)?;
                    }
                    s.set(&at_key, &piece.updated_ms.to_string())?;
                    wrote = true;
                }

                for (provider, models) in &merged.scoped_words {
                    if before.scoped_words.get(provider) != Some(models) {
                        s.set(&format!("{SCOPED_WORDS}{provider}"), &serde_json::to_string(models)?)?;
                        wrote = true;
                    }
                }
                if merged.own_words != before.own_words {
                    let checked = told::own(&merged.own_words.text)?;
                    if checked.is_empty() {
                        s.unset(OWN_WORDS)?;
                    } else {
                        s.set(OWN_WORDS, checked)?;
                    }
                    s.set(OWN_WORDS_AT, &merged.own_words.updated_ms.to_string())?;
                    wrote = true;
                }
                Ok(wrote)
            })?;
        }

        if merged.forges != before.forges {
            any_applied |= self.forges.apply_synced(&merged.forges)?;
        }
        if merged.oauth_apps != before.oauth_apps {
            any_applied |= self.connectors.apply_synced_apps(&merged.oauth_apps)?;
        }
        if merged.connectors != before.connectors {
            any_applied |= self.connectors.apply_synced_accounts(&merged.connectors)?;
        }
        if merged.pinned_dock != before.pinned_dock {
            let mut valid = Vec::new();
            for part in &merged.pinned_dock.items {
                let trimmed = part.trim();
                let Some((plugin_id, dock_id)) = trimmed.split_once(':') else { continue };
                if !valid_plugin_id(plugin_id) || !valid_plugin_tool_name(dock_id) {
                    continue;
                }
                if !valid.iter().any(|existing: &String| existing == trimmed) {
                    valid.push(trimmed.to_owned());
                    if valid.len() >= MAX_PINNED_DOCK_ITEMS {
                        break;
                    }
                }
            }
            Settings::write(&self.shared, |s| {
                if valid.is_empty() {
                    s.unset(PINNED_DOCK)?;
                } else {
                    s.set(PINNED_DOCK, &valid.join(","))?;
                }
                s.set(PINNED_DOCK_AT, &merged.pinned_dock.updated_ms.to_string())?;
                Ok(())
            })?;
            any_applied = true;
        }
        if merged.pinned_spells != before.pinned_spells {
            let valid = normalize_pinned_spells(merged.pinned_spells.items.iter().map(String::as_str));
            Settings::write(&self.shared, |s| {
                if valid.is_empty() {
                    s.unset(PINNED_SPELLS)?;
                } else {
                    s.set(PINNED_SPELLS, &valid.join(","))?;
                }
                s.set(PINNED_SPELLS_AT, &merged.pinned_spells.updated_ms.to_string())?;
                Ok(())
            })?;
            any_applied = true;
        }
        if merged.agents != before.agents {
            any_applied |= self.apply_synced_agent_prefs(&before.agents, &merged.agents)?;
        }
        if merged.plugins != before.plugins
            && let Some(plugins) = self.plugins.get()
        {
            any_applied |= plugins.apply_synced_with_policy(&merged.plugins, allow_privileged)?;
        }
        if merged.rex_hosts != before.rex_hosts
            && let Some(rex) = self.rex.get()
        {
            any_applied |= rex.apply_synced(&merged.rex_hosts)?;
        }

        if any_applied {
            self.shared.tell(Change::Settings);
        }
        Ok(())
    }

    fn apply_synced_agent_prefs(&self, before: &SyncedAgentPrefs, merged: &SyncedAgentPrefs) -> Result<bool> {
        let incoming_default = merged.default_agent.text.trim();
        let default_install_present = !incoming_default.is_empty()
            && incoming_default != AGENT_AUTO
            && incoming_default != AGENT_CUSTOM
            && (self.agents.start(incoming_default).is_some() || self.profile(incoming_default).is_some());
        Settings::write(&self.shared, |s| {
            let mut wrote = false;
            if merged.default_agent != before.default_agent && merged.default_agent.updated_ms > 0 {
                let text = merged.default_agent.text.trim();
                if text != AGENT_CUSTOM {
                    if text.is_empty() || text == AGENT_AUTO {
                        s.set(AGENT, AGENT_AUTO)?;
                        s.unset(AGENT_SYNCED)?;
                    } else if default_install_present && s.get(&format!("{AGENT_DISABLED}{text}"))?.is_none() {
                        s.set(AGENT, text)?;
                        s.unset(AGENT_SYNCED)?;
                    } else {
                        s.set(AGENT_SYNCED, text)?;
                    }
                    s.set(AGENT_AT, &merged.default_agent.updated_ms.to_string())?;
                    wrote = true;
                }
            }
            if merged.auto_failover != before.auto_failover && merged.auto_failover.updated_ms > 0 {
                if merged.auto_failover.value {
                    s.set(AUTO_FAILOVER, "true")?;
                } else {
                    s.unset(AUTO_FAILOVER)?;
                }
                s.set(AUTO_FAILOVER_AT, &merged.auto_failover.updated_ms.to_string())?;
                wrote = true;
            }
            if merged.failover_order != before.failover_order && merged.failover_order.updated_ms > 0 {
                let mut ids = Vec::new();
                for part in merged.failover_order.items.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
                    if !ids.iter().any(|existing: &String| existing == part) {
                        ids.push(part.to_owned());
                    }
                }
                if ids.is_empty() {
                    s.unset(FAILOVER_ORDER)?;
                } else {
                    s.set(FAILOVER_ORDER, &ids.join(","))?;
                }
                s.set(FAILOVER_ORDER_AT, &merged.failover_order.updated_ms.to_string())?;
                wrote = true;
            }
            if merged.compact_at != before.compact_at && merged.compact_at.updated_ms > 0 {
                let v = merged.compact_at.value;
                if v == 0 || (100_000..=1_000_000).contains(&v) {
                    if v == 0 {
                        s.unset(COMPACT_AT)?;
                    } else {
                        s.set(COMPACT_AT, &v.to_string())?;
                    }
                    s.set(COMPACT_AT_TS, &merged.compact_at.updated_ms.to_string())?;
                    wrote = true;
                }
            }
            if merged.guardian != before.guardian && merged.guardian.updated_ms > 0 {
                if merged.guardian.value {
                    s.unset(GUARDIAN)?;
                } else {
                    s.set(GUARDIAN, "false")?;
                }
                s.set(GUARDIAN_AT, &merged.guardian.updated_ms.to_string())?;
                wrote = true;
            }
            for (opt_key, entry) in &merged.options {
                if before.options.get(opt_key) == Some(entry) || entry.updated_ms == 0 {
                    continue;
                }
                if opt_key.is_empty()
                    || opt_key.len() > MAX_SYNCED_OPTION_BYTES
                    || entry.text.len() > MAX_SYNCED_OPTION_BYTES
                {
                    continue;
                }
                let val_key = format!("{OPTION}{opt_key}");
                let at_key = format!("{OPTION_AT}{opt_key}");
                if entry.text.is_empty() {
                    s.unset(&val_key)?;
                } else {
                    s.set(&val_key, &entry.text)?;
                }
                s.set(&at_key, &entry.updated_ms.to_string())?;
                wrote = true;
            }
            for (agent_id, entry) in &merged.team_access {
                if before.team_access.get(agent_id) == Some(entry) || entry.updated_ms == 0 {
                    continue;
                }
                if agent_id.is_empty()
                    || agent_id.len() > MAX_SYNCED_OPTION_BYTES
                    || entry.text.len() > MAX_SYNCED_OPTION_BYTES
                {
                    continue;
                }
                let Some(access) = AgentTeamAccess::parse(&entry.text) else { continue };
                let val_key = format!("{TEAM_ACCESS}{agent_id}");
                let at_key = format!("{TEAM_ACCESS_AT}{agent_id}");
                if access.is_default() {
                    s.unset(&val_key)?;
                } else {
                    s.set(&val_key, access.as_str())?;
                }
                s.set(&at_key, &entry.updated_ms.to_string())?;
                wrote = true;
            }
            Ok(wrote)
        })
    }
}
