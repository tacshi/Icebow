//! What holds settings, a computer or an app, and having it change them.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Result, anyhow, bail};
use icebow_proto::{
    AppAct, Call, DeviceId, Event, HostId, HostSettings, Project, ProviderInstructions, SessionId, SettingChange,
    SharedConfig, SyncedStringList, SyncedText, THIS_COMPUTER, normalize_pinned_spells,
};
use serde::{Deserialize, Serialize};

use super::rows::{self, HERE, Row, Rows};
use crate::{
    errand::{Place, door_of, place},
    host::{App, Host, Screen},
    machine::time::now_ms,
};

/// How long another computer may take to say what its settings are, and to change them.
const READING: Duration = Duration::from_secs(12);
const CHANGING: Duration = Duration::from_secs(60);

enum Holder {
    Computer { place: Place, settings: Box<HostSettings>, projects: Vec<Project> },
    App(App),
}

/// A computer or an app, with its settings as they are.
pub(super) struct Held {
    holder: Holder,
    pub(super) name: String,
    rows: Rows,
}

/// What a [`Held`] is found again by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Which {
    Here,
    There(HostId),
    App(Option<DeviceId>),
}

impl Held {
    pub(super) async fn computer(host: &Host, wanted: &str) -> Result<Self> {
        Self::of_place(host, place(host.name().as_deref(), host.computers(), wanted)?).await
    }

    /// The app on the device called `device` or, with none named, the one the person of `session` uses.
    pub(super) async fn app(host: &Host, session: &SessionId, device: &str) -> Result<Self> {
        let (app, name) = host.app_for(session, device)?;
        Self::of_app(host, app, name).await
    }

    pub(super) async fn again(host: &Host, which: &Which, name: &str) -> Result<Self> {
        match which {
            Which::Here => Self::of_place(host, Place::Here).await,
            Which::There(id) => {
                let there = host.computers().into_iter().find(|computer| computer.id == *id);
                let there = there.ok_or_else(|| anyhow!("{name} is no longer paired with this computer."))?;
                Self::of_place(host, Place::There(there)).await
            }
            Which::App(device) => {
                let app = host.app_on(device.as_ref());
                let app = app.ok_or_else(|| anyhow!("Icebow is not open on {name} now. Open it there first."))?;
                Self::of_app(host, app, name.to_owned()).await
            }
        }
    }

    async fn of_app(host: &Host, app: App, name: String) -> Result<Self> {
        let rows = rows::of_app(host.ask_app(&app, AppAct::Look).await?);
        Ok(Self { holder: Holder::App(app), name, rows })
    }

    async fn of_place(host: &Host, place: Place) -> Result<Self> {
        let (name, settings, projects) = match &place {
            Place::Here => {
                let projects = match host.recent_snapshot(None, 0, true)? {
                    Event::Snapshot { projects, .. } => projects,
                    _ => Vec::new(),
                };
                (host.name().unwrap_or_else(|| "this computer".to_owned()), host.settings(), projects)
            }
            Place::There(there) => {
                let door = door_of(host, there);
                let reading =
                    tokio::task::spawn_blocking(move || icebow_client::brief_settings_and_overview(&door, READING));
                let read = tokio::time::timeout(READING, reading)
                    .await
                    .map_err(|_| anyhow!("{} did not answer in time.", there.name))??
                    .map_err(|why| anyhow!("{}: {why}", there.name))?;
                let Some((settings, overview)) = read else {
                    bail!("Icebow on {} is too old to be asked for its settings. Update it there first.", there.name)
                };
                (there.name.clone(), settings, overview.map(|it| it.projects).unwrap_or_default())
            }
        };
        let computers = if matches!(place, Place::Here) { host.computers() } else { Vec::new() };
        let rows = rows::of_computer(&settings, &projects, &computers);
        Ok(Self { holder: Holder::Computer { place, settings: Box::new(settings), projects }, name, rows })
    }

    pub(super) fn which(&self) -> Which {
        match &self.holder {
            Holder::Computer { place: Place::Here, .. } => Which::Here,
            Holder::Computer { place: Place::There(there), .. } => Which::There(there.id.clone()),
            Holder::App(app) => Which::App(app.device.clone()),
        }
    }

    /// Its settings that have all of `words` in them, or all of them in brief, in words for an agent.
    pub(super) fn told(&self, words: &[String]) -> Option<String> {
        let title = match &self.holder {
            Holder::App(_) => format!("Settings of the Icebow app on {}", self.name),
            Holder::Computer { .. } => format!("Settings of {}", self.name),
        };
        let brief = if words.is_empty() { ", in brief: read with `about` for what they do and take." } else { ":" };
        self.rows.told(words).map(|told| format!("{title}{brief}\n{told}"))
    }

    /// The setting `key` names, unless this only takes it from its own screen.
    pub(super) fn row(&self, key: &str) -> Result<Row> {
        let row = self.rows.find(key).map_err(|why| anyhow!(why))?;
        let own_screen = row.setting.own_screen_of(&row.id);
        match self.which() {
            Which::There(_) if own_screen => {
                bail!("{} is changed on {}\u{2019}s own screen, or by an agent there.", row.label, self.name)
            }
            Which::App(Some(_)) if own_screen => {
                bail!("{} is changed in Settings on {} itself.", row.label, self.name)
            }
            _ => Ok(row),
        }
    }

    /// Has it set `row` to `value`.
    pub(super) async fn set(&self, host: &Arc<Host>, row: &Row, value: &str) -> Result<()> {
        let (place, settings, projects) = match &self.holder {
            Holder::Computer { place, settings, projects } => (place, settings, projects),
            Holder::App(app) => {
                let change = SettingChange { key: row.key(), value: Some(value.to_owned()) };
                return host.ask_app(app, AppAct::Change { changes: vec![change] }).await.map(drop);
            }
        };
        let call = call(row, value, settings, projects)?;
        match place {
            Place::Here => host.answer_on(call, None, Screen::Own).await.map(drop),
            Place::There(there) => {
                let door = door_of(host, there);
                tokio::task::spawn_blocking(move || icebow_client::ask_timeout(&door, call, CHANGING))
                    .await?
                    .map(drop)
                    .map_err(|why| anyhow!("{}: {why}", there.name))
            }
        }
    }
}

/// What a computer is told to set `row` to `value`.
fn call(row: &Row, value: &str, settings: &HostSettings, projects: &[Project]) -> Result<Call> {
    let (id, on) = (row.id.clone(), value == "true");
    let parts = || id.split_once(':').map(|(of, part)| (of.to_owned(), part.to_owned())).unwrap_or_default();
    let later = |than: u64| now_ms().max(than + 1);
    Ok(match row.setting.key {
        "agent-installed:" if on => Call::InstallAgent { agent: id },
        "agent-installed:" => Call::UninstallAgent { agent: id },
        "auto-allow:" => {
            Call::Unasked { host: HostId(if id == HERE { THIS_COMPUTER.to_owned() } else { id }), unasked: on }
        }
        "auto-move:" => {
            Call::MovesUnasked { host: HostId(if id == HERE { THIS_COMPUTER.to_owned() } else { id }), unasked: on }
        }
        "project:" if on => Call::AddProject { path: id },
        "project:" => {
            let project = projects.iter().find(|project| Path::new(&project.path) == Path::new(&id));
            let Some(project) = project else { bail!("{id} is not one of its projects.") };
            Call::RemoveProject { project: project.id.clone() }
        }
        "plugin-enabled:" => Call::SetPluginEnabled { plugin: id, enabled: on, local_only: false },
        "plugin-notices:" => Call::SetPluginNotices { plugin: id, enabled: on },
        "plugin-config:" => {
            let (plugin, key) = parts();
            let schema = settings.plugins.iter().find(|one| one.id == plugin).map(|one| &one.config_schema);
            let field = schema.and_then(|fields| fields.iter().find(|field| field.key == key));
            let kind = field.map(|field| field.kind).unwrap_or_default();
            Call::SetPluginConfig { plugin, key, value: rows::as_value(kind, value) }
        }
        "plugin-schedule-host:" => Call::SetPluginScheduleHost { plugin: id, host_id: value.to_owned() },
        "plugin-tool-auto-allow:" => {
            let (plugin, tool) = parts();
            Call::SetPluginToolAutoAllow { plugin, tool, auto_allow: on }
        }
        "rex-enabled:" => Call::RexSetEnabled { id, enabled: on },
        "rex-notify:" => Call::RexSetNotifyBlocked { id, notify_blocked: on },
        "pinned_spells" => {
            let kept = settings.shared_config.as_ref().map_or(0, |config| config.pinned_spells.updated_ms);
            let items = normalize_pinned_spells(value.split(','));
            let pinned_spells = SyncedStringList { updated_ms: later(kept), items };
            Call::SyncConfig { config: SharedConfig { pinned_spells, ..SharedConfig::default() } }
        }
        "agent-words:" => {
            let (agent, model) = id.split_once(':').unwrap_or((&id, ""));
            let kept = settings.shared_config.as_ref().and_then(|config| config.scoped_words.get(agent));
            let kept =
                kept.and_then(|words| if model.is_empty() { Some(&words.all_models) } else { words.models.get(model) });
            let words =
                SyncedText { updated_ms: later(kept.map_or(0, |words| words.updated_ms)), text: value.to_owned() };
            let mut scope = ProviderInstructions::default();
            match model {
                "" => scope.all_models = words,
                model => drop(scope.models.insert(model.to_owned(), words)),
            }
            let scoped_words = [(agent.to_owned(), scope)].into();
            Call::SyncConfig { config: SharedConfig { scoped_words, ..SharedConfig::default() } }
        }
        _ => Call::Set { key: row.key(), value: value.to_owned() },
    })
}

#[cfg(test)]
mod tests {
    use icebow_proto::{
        AgentOffer, PluginConfigField, PluginConfigKind, PluginSummary, ProjectId, SETTINGS, SettingGuard, SettingPlace,
    };
    use serde_json::Value;

    use super::*;

    fn told(settings: &HostSettings, key: &str, value: &str) -> Call {
        let project = serde_json::json!({ "id": "p1", "name": "here", "path": "/code/here" });
        let project: Project = serde_json::from_value(project).unwrap();
        let rows = rows::of_computer(settings, std::slice::from_ref(&project), &[]);
        let row = rows.find(key).unwrap();
        call(&row, value, settings, &[project]).unwrap()
    }

    #[test]
    fn each_setting_is_changed_by_the_call_that_changes_it() {
        let agent = AgentOffer {
            id: "codex-acp".into(),
            name: "Codex".into(),
            found: true,
            installable: true,
            ..AgentOffer::default()
        };
        let settings = HostSettings {
            agents: vec![agent],
            shared_config: Some(SharedConfig::default()),
            ..HostSettings::default()
        };
        let set = |key: &str, value: &str| Call::Set { key: key.into(), value: value.into() };
        assert_eq!(told(&settings, "keep_awake", "always"), set("keep_awake", "always"));
        assert_eq!(told(&settings, "keep_display_awake", "true"), set("keep_display_awake", "true"));
        assert_eq!(told(&settings, "agent-disabled:Codex", "true"), set("agent-disabled:codex-acp", "true"));
        assert_eq!(
            told(&settings, "agent-installed:codex-acp", "true"),
            Call::InstallAgent { agent: "codex-acp".into() }
        );
        assert_eq!(
            told(&settings, "auto-allow:here", "true"),
            Call::Unasked { host: HostId(THIS_COMPUTER.into()), unasked: true }
        );
        assert_eq!(
            told(&settings, "auto-move:here", "true"),
            Call::MovesUnasked { host: HostId(THIS_COMPUTER.into()), unasked: true }
        );
        assert_eq!(told(&settings, "project:/code/new", "true"), Call::AddProject { path: "/code/new".into() });
        assert_eq!(
            told(&settings, "project:/code/here", "false"),
            Call::RemoveProject { project: ProjectId("p1".into()) }
        );
        let Call::SyncConfig { config } = told(&settings, "agent-words:codex-acp:large", "Be brief.") else {
            panic!("words for one model are synced")
        };
        assert_eq!(config.scoped_words["codex-acp"].models["large"].text, "Be brief.");
        assert_eq!(config.scoped_words["codex-acp"].all_models.updated_ms, 0, "the rest stays as it is");
    }

    /// What `Call::Set` takes is a list of its own, so each is tried on a host.
    #[tokio::test]
    async fn every_setting_a_host_is_told_to_set_is_one_it_takes() {
        let home = std::env::temp_dir().join(format!("icebow-settings-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let terminals = Arc::new(crate::Terminals::default());
        let host = Host::open(&home, Duration::from_millis(50), None, vec![], vec![], None, terminals).unwrap();
        let settings = rows::tests::full();
        let rows = rows::of_computer(&settings, &[], &[]);
        for one in SETTINGS.iter().filter(|one| one.place == SettingPlace::Computer) {
            let Some(row) = rows.first(one.key).filter(|row| row.guard != SettingGuard::Person) else { continue };
            let call = call(&row, &row.value, &settings, &[]).unwrap();
            if matches!(call, Call::Set { .. })
                && let Err(why) = host.answer_on(call, None, Screen::Own).await
            {
                assert!(!why.to_string().contains("no setting called"), "{}: {why}", one.key);
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_plugins_setting_keeps_its_kind() {
        let plugin: PluginSummary = serde_json::from_value(serde_json::json!({
            "id": "notes", "name": "Notes", "version": "1", "enabled": true,
        }))
        .unwrap();
        let field = |key: &str, kind| PluginConfigField {
            key: key.into(),
            label: key.into(),
            description: String::new(),
            kind,
            default_value: Value::Null,
            options: Vec::new(),
            per_computer: false,
        };
        let config_schema = vec![
            field("daily", PluginConfigKind::Boolean),
            field("folder", PluginConfigKind::String),
            field("replies", PluginConfigKind::AgentModel),
        ];
        let config_values = [("replies".to_owned(), serde_json::json!({ "agent": "quill-acp", "effort": "high" }))];
        let plugin = PluginSummary { config_schema, config_values: config_values.into(), ..plugin };
        let settings = HostSettings { plugins: vec![plugin], ..HostSettings::default() };
        let set = |key: &str, value| Call::SetPluginConfig { plugin: "notes".into(), key: key.into(), value };
        assert_eq!(told(&settings, "plugin-config:notes:daily", "true"), set("daily", Value::Bool(true)));
        assert_eq!(told(&settings, "plugin-config:notes:folder", "true"), set("folder", Value::String("true".into())));
        let replies = rows::of_computer(&settings, &[], &[]).find("plugin-config:notes:replies").unwrap();
        for (value, kept) in [
            (replies.value.as_str(), serde_json::json!({ "agent": "quill-acp", "effort": "high" })),
            ("quill-acp, quill-5", serde_json::json!({ "agent": "quill-acp", "model": "quill-5" })),
            ("", serde_json::json!({})),
        ] {
            assert_eq!(told(&settings, "plugin-config:notes:replies", value), set("replies", kept), "{value}");
        }
    }
}
