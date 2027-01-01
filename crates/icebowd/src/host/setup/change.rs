//! Changing this host's settings, each as the catalog of settings has it.

use anyhow::{Result, anyhow, bail};
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, MAX_PINNED_DOCK_ITEMS, ProxyMode, SettingPlace, setting, valid_plugin_id,
    valid_plugin_tool_name,
};

use super::{
    AGENT, AGENT_AT, AGENT_DISABLED, AGENT_PATH, AGENT_PIN, AGENT_SOURCE, AGENT_SYNCED, ALLOW_TUNNELS, AUTO_FAILOVER,
    AUTO_FAILOVER_AT, BRING_IN_NEW, COMMAND, COMPACT_AT, COMPACT_AT_TS, ERRAND_DEFAULTS_ONLY, FAILOVER_ORDER,
    FAILOVER_ORDER_AT, GITHUB, GUARDIAN, GUARDIAN_AT, INSTRUCTION, INSTRUCTION_DELETED, INSTRUCTION_OFF, KEEP_AWAKE,
    KEEP_DISPLAY_AWAKE, MACHINE_NOTE, MAX_SYNCED_OPTION_BYTES, OPTION, OWN_WORDS, PINNED_DOCK, PINNED_DOCK_AT,
    PREFER_GLOBAL_AGENTS, PROXY, PROXY_MODE, PROXY_NO_PROXY, PROXY_URL, RELAYS, Setup, TEAM_ACCESS, TEAM_ACCESS_AT,
    TEAM_MAX_LIVE, TEAM_MAX_WAKES, bump_ms,
};
use crate::{
    agent::{pins_release, sdk_release},
    host::shared::{Change, NAME, Screen, Settings},
};

impl Setup {
    pub(in crate::host) fn set(&self, key: &str, value: &str, screen: Screen) -> Result<()> {
        let Some((one, id)) = setting(key).filter(|(one, _)| one.place == SettingPlace::Computer) else {
            bail!("This host has no setting called {key}. It may need updating.")
        };
        if one.own_screen_of(id) && screen == Screen::Elsewhere {
            bail!("A host's settings are changed on the host's own screen.")
        }
        let value = one.clean(value).map_err(|why| anyhow!(why))?;
        let key = format!("{}{id}", one.key);
        // What a setting starts as is not kept, so that it can change with Icebow.
        let kept = Some(value.as_str()).filter(|value| !value.is_empty() && one.usual != Some(value));
        match one.key {
            OPTION => self.choose_option(id, &value)?,
            INSTRUCTION | INSTRUCTION_OFF | INSTRUCTION_DELETED | OWN_WORDS => self.set_words(&key, &value)?,
            RELAYS => self.set_relays(&value)?,
            PROXY => self.set_proxy_value(&value)?,
            PROXY_MODE | PROXY_URL | PROXY_NO_PROXY => {
                let mut proxy = self.proxy();
                match one.key {
                    PROXY_MODE => proxy.mode = ProxyMode::parse(&value).unwrap_or_default(),
                    PROXY_URL => proxy.url = value,
                    _ => proxy.no_proxy = value,
                }
                self.save_proxy(proxy)?;
            }
            AGENT => self.set_usual_agent(&value)?,
            COMMAND => self.set_setting(COMMAND, &value)?,
            AUTO_FAILOVER => self.write_stamped(&key, AUTO_FAILOVER_AT, kept)?,
            COMPACT_AT => self.write_stamped(&key, COMPACT_AT_TS, kept)?,
            GUARDIAN => self.write_stamped(&key, GUARDIAN_AT, kept)?,
            FAILOVER_ORDER => {
                value.split(',').filter(|id| !id.is_empty()).try_for_each(|id| self.known_agent(id))?;
                self.write_stamped(&key, FAILOVER_ORDER_AT, kept)?;
            }
            PINNED_DOCK => {
                pinnable(&value)?;
                self.write_stamped(&key, PINNED_DOCK_AT, kept)?;
            }
            TEAM_ACCESS => {
                if id.len() > MAX_SYNCED_OPTION_BYTES {
                    bail!("Invalid agent id `{id}` for team access.")
                }
                self.write_stamped(&key, &format!("{TEAM_ACCESS_AT}{id}"), kept)?;
            }
            AGENT_DISABLED => {
                self.known_agent(id)?;
                self.keep(&key, kept)?;
                if kept.is_some() && self.setting(AGENT).as_deref() == Some(id) {
                    self.unset_setting(AGENT)?;
                }
            }
            AGENT_SOURCE | AGENT_PATH => {
                if !self.agents.knows(id) {
                    bail!("This host does not know an agent called {id}.")
                }
                self.keep(&key, kept)?;
                self.sync_agent_prefs();
                self.agents.clear_runtime_state(Some(id));
                if let Some(name) = self.agents.name_of(id) {
                    self.probes().remove(&name);
                }
            }
            AGENT_PIN => {
                if !pins_release(id) {
                    bail!("Icebow\u{2019}s copy of {id} runs only the release it was built with.")
                }
                let release = kept.map(|asked| {
                    sdk_release(asked).ok_or_else(|| {
                        anyhow!(
                            "The Claude Agent SDK release must be latest or a version such as 0.3.354, not {asked}."
                        )
                    })
                });
                self.keep(&key, release.transpose()?.as_deref())?;
                self.sync_agent_prefs();
            }
            PREFER_GLOBAL_AGENTS => {
                self.keep(&key, kept)?;
                self.sync_agent_prefs();
                self.agents.clear_runtime_state(None);
                self.probes().clear();
            }
            KEEP_AWAKE | KEEP_DISPLAY_AWAKE => {
                self.keep(&key, kept)?;
                self.awake.settle();
            }
            NAME | MACHINE_NOTE | GITHUB | ALLOW_TUNNELS | BRING_IN_NEW | ERRAND_DEFAULTS_ONLY | TEAM_MAX_LIVE
            | TEAM_MAX_WAKES => self.keep(&key, kept)?,
            // Changed by a call of its own.
            _ => bail!("This host has no setting called {key}. It may need updating."),
        }
        self.tell(Change::Settings);
        Ok(())
    }

    fn keep(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => self.set_setting(key, value),
            None => self.unset_setting(key),
        }
    }

    fn known_agent(&self, id: &str) -> Result<()> {
        if !self.agents.knows(id) && self.profile(id).is_none() {
            bail!("This host does not know an agent called {id}.")
        }
        Ok(())
    }

    fn set_usual_agent(&self, id: &str) -> Result<()> {
        if id == AGENT_CUSTOM {
            return self.set_setting(AGENT, id);
        }
        if id != AGENT_AUTO {
            self.known_agent(id)?;
        }
        let next = bump_ms(self.setting(AGENT_AT).and_then(|at| at.parse::<u64>().ok()).unwrap_or(0));
        Settings::write(&self.shared, |s| {
            s.set(AGENT, id)?;
            s.unset(AGENT_SYNCED)?;
            s.set(AGENT_AT, &next.to_string())
        })
    }
}

/// Checks that each of `keys` names a plugin's app, and that they are no more than fit.
fn pinnable(keys: &str) -> Result<()> {
    let keys: Vec<&str> = keys.split(',').filter(|key| !key.is_empty()).collect();
    if keys.len() > MAX_PINNED_DOCK_ITEMS {
        bail!("You can pin at most {MAX_PINNED_DOCK_ITEMS} plugin apps to the dock.")
    }
    for key in keys {
        let Some((plugin, dock)) = key.split_once(':') else {
            bail!("Pinned dock entry `{key}` must be formatted as `<plugin>:<dock_id>`.")
        };
        if !valid_plugin_id(plugin) || !valid_plugin_tool_name(dock) {
            bail!("Pinned dock entry `{key}` contains an invalid plugin or dock id.")
        }
    }
    Ok(())
}
