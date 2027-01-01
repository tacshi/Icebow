//! The settings there are on a computer or in an app, each with its value now.

use std::borrow::Cow;

use icebow_proto::{
    AgentOffer, Computer, HostSettings, Instruction, PluginAgentModel, PluginConfigKind, PluginSummary,
    PluginToolApproval, Project, ProxySettings, Setting, SettingGuard, SettingKind, SettingNow, setting,
};
use serde_json::Value;

use super::pick;

/// How much of a value is said on one line, in characters.
const LINE: usize = 100;
/// How many settings are told in full at once.
const MOST_TOLD: usize = 40;
/// How many of one kind are listed one by one in brief.
const FEW: usize = 6;
/// What `auto-allow:` and `auto-move:` call the computer itself.
pub(super) const HERE: &str = "here";

#[derive(Debug, Clone)]
pub(super) struct Choice {
    pub(super) value: String,
    pub(super) name: String,
}

#[derive(Debug, Clone)]
pub(super) struct Row {
    pub(super) setting: &'static Setting,
    /// What it is of, for one of many.
    pub(super) id: String,
    /// That as the person knows it.
    of: String,
    /// What the person knows it as.
    pub(super) label: String,
    pub(super) value: String,
    /// What it starts as, where that is known.
    usual: Option<String>,
    choices: Vec<Choice>,
    /// The agents there are, for one that is a [`pick`] of them.
    agents: Option<Vec<AgentOffer>>,
    pub(super) guard: SettingGuard,
    /// Whether changing it changes more than setting it back does.
    for_good: bool,
}

/// `text` on one line, cut where that gets long.
fn line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LINE) {
        Some((cut, _)) => format!("{}\u{2026}", &line[..cut]),
        None => line,
    }
}

impl Row {
    fn new(setting: &'static Setting, id: &str, of: &str, value: impl Into<String>) -> Self {
        let of = if of.is_empty() { id } else { of };
        let label = if of.is_empty() { setting.name.to_owned() } else { format!("{}: {of}", setting.name) };
        Self {
            setting,
            id: id.to_owned(),
            of: of.to_owned(),
            label,
            value: value.into(),
            usual: setting.usual.map(str::to_owned),
            choices: Vec::new(),
            agents: None,
            guard: setting.guard_of(id),
            for_good: setting.for_good,
        }
    }

    pub(super) fn key(&self) -> String {
        format!("{}{}", self.setting.key, self.id)
    }

    fn is(&self, setting: &Setting, id: &str) -> bool {
        self.setting.key == setting.key && (self.id == id || self.of.eq_ignore_ascii_case(id))
    }

    /// Whether `value` is an address with a password in it. A plugin takes any text for its settings,
    /// so there a whole address is taken for one.
    fn has_password(&self, value: &str) -> bool {
        let address = match self.setting.kind {
            SettingKind::Address { .. } => true,
            _ => self.setting.key == "plugin-config:" && value.contains("://") && !value.contains(char::is_whitespace),
        };
        address && ProxySettings::redact_url(value) != value.trim()
    }

    /// `value` without a password that is in it. All else is said as it is: the person allows only
    /// what they can read, so what an agent gives a plugin is told whole too.
    fn said<'a>(&self, value: &'a str) -> Cow<'a, str> {
        let given = self.setting.key == "plugin-config:" && value != self.value;
        if !given && self.has_password(value) { ProxySettings::redact_url(value).into() } else { value.into() }
    }

    /// `value` by the name of the choice it is, or on or off.
    fn named(&self, value: &str) -> Option<String> {
        let choice = self.choices.iter().find(|choice| choice.value == value && !choice.name.is_empty());
        match self.setting.kind {
            _ if choice.is_some() => choice.map(|choice| line(&choice.name)),
            SettingKind::Switch => Some(if value == "true" { "on" } else { "off" }.to_owned()),
            _ if value.is_empty() => Some("not set".to_owned()),
            _ => self.agents.as_ref().map(|agents| line(&pick::named(agents, value))),
        }
    }

    /// `value` as it is said to the person and to agents, on one line and without what is secret.
    pub(super) fn shown(&self, value: &str) -> String {
        self.named(value).unwrap_or_else(|| line(&self.said(value)))
    }

    /// `value` in full, when the line of it does not say it all.
    pub(super) fn in_full<'a>(&self, value: &'a str) -> Option<Cow<'a, str>> {
        let said = self.said(value);
        (self.named(value).is_none() && line(&said) != said).then_some(said)
    }

    /// Whether setting it back to what it is undoes a change of it to `after`. What a password was
    /// in is not kept, so that it does not outlive the setting.
    pub(super) fn can_be_undone(&self, after: &str) -> bool {
        !self.for_good && !self.has_password(&self.value) && !self.has_password(after)
    }

    /// `asked` as this setting keeps it, or what it starts as when that is `None`.
    pub(super) fn wanted(&self, asked: Option<&str>) -> Result<String, String> {
        let Some(asked) = asked else {
            return self.usual.clone().ok_or_else(|| format!("Say what {} should be.", self.label));
        };
        if let Some(agents) = &self.agents {
            return pick::picked(agents, asked);
        }
        if !self.choices.is_empty() && !matches!(self.setting.kind, SettingKind::List | SettingKind::Switch) {
            let asked = asked.trim();
            let same = |known: &str| known.eq_ignore_ascii_case(asked);
            let found = self.choices.iter().find(|choice| same(&choice.value));
            let found = found.or_else(|| self.choices.iter().find(|choice| same(&choice.name)));
            return match found {
                Some(choice) => Ok(choice.value.clone()),
                None => Err(format!("{} cannot be {asked}. There is: {}.", self.label, self.told_choices())),
            };
        }
        let value = self.setting.clean(asked)?;
        match self.setting.key {
            "instruction:" if value.is_empty() => {
                Err(format!("To have agents not told it, set instruction-off:{} to true.", self.id))
            }
            // Said now, not once the person has allowed it.
            "proxy_url" if !value.is_empty() => ProxySettings::validate_url(&value),
            "relays" => icebow_link::Relays::named(&value).map(|relays| relays.name().to_owned()),
            _ => Ok(value),
        }
    }

    fn told_choices(&self) -> String {
        let told = |choice: &Choice| match choice.name.is_empty() || choice.name == choice.value {
            true if choice.value.is_empty() => "\"\"".to_owned(),
            true => choice.value.clone(),
            false => format!("{} ({})", choice.value, choice.name),
        };
        self.choices.iter().map(told).collect::<Vec<_>>().join(", ")
    }

    /// Its value now for an agent, as it would give it back.
    fn told_value(&self) -> String {
        match self.setting.kind {
            SettingKind::Switch => self.value.clone(),
            _ if self.value.is_empty() => "\"\"".to_owned(),
            _ => self.said(&self.value).into_owned(),
        }
    }

    /// Itself on one line, as short as it can be.
    fn brief(&self) -> String {
        match self.in_full(&self.value) {
            Some(full) => format!("{} = ({} characters)", self.key(), full.chars().count()),
            None => format!("{} = {}", self.key(), self.told_value()),
        }
    }

    /// Itself with all there is to know to change it.
    fn told(&self) -> String {
        let takes = match &self.agents {
            Some(agents) => pick::takes(agents),
            None if self.choices.is_empty() => self.setting.takes(),
            None => self.told_choices(),
        };
        let mut told = format!("- {} = {}\n  {}.", self.key(), self.told_value(), self.label);
        if !self.setting.about.is_empty() {
            told.push_str(&format!(" {}", self.setting.about));
        }
        if self.guard != SettingGuard::Person && !takes.is_empty() {
            told.push_str(&format!(" Takes {takes}."));
        }
        told.push_str(match self.guard {
            SettingGuard::Free => " Changes at once.",
            SettingGuard::Ask => " The person is asked.",
            SettingGuard::Guardrail => " The person is asked, with a warning.",
            SettingGuard::Person => " Only the person changes it: changing it opens its page for them.",
        });
        told
    }

    /// Whether every one of `words` is in what there is to know it by.
    fn is_about(&self, words: &[String]) -> bool {
        let known = [self.setting.page, &self.key(), &self.label, self.setting.about].join(" ").to_lowercase();
        words.iter().all(|word| known.contains(word))
    }
}

fn row(key: &str, of: &str, value: impl Into<String>) -> Option<Row> {
    let (setting, id) = setting(key)?;
    Some(Row::new(setting, id, of, value))
}

/// The settings of one computer or app.
pub(super) struct Rows(Vec<Row>);

impl Rows {
    /// The one `key` names: by what it is of too, as the person knows it.
    pub(super) fn find(&self, key: &str) -> Result<Row, String> {
        let Some((setting, id)) = setting(key) else {
            return Err(format!(
                "There is no setting called {key}. Read them first, with `about` for what you look for."
            ));
        };
        if let Some(found) = self.0.iter().find(|row| row.is(setting, id)) {
            return Ok(found.clone());
        }
        // The person reads it on a line of its own.
        if id.contains(char::is_control) {
            return Err(format!("There is no {} of that name.", setting.name));
        }
        let agent = |id: &str| self.0.iter().any(|row| row.setting.key == "agent-words:" && row.id == id);
        let open = match setting.key {
            // It may be a folder of another computer, whose paths are not written as they are here.
            "project:" => id.starts_with('/') || std::path::Path::new(id).is_absolute() || id.contains(":\\"),
            "pinned-model:" => id.contains(':'),
            "agent-words:" => id.split_once(':').is_some_and(|(of, model)| agent(of) && !model.is_empty()),
            _ => false,
        };
        if open {
            return Ok(Row::new(setting, id, "", if setting.key == "agent-words:" { "" } else { "false" }));
        }
        let ids: Vec<&str> = self.alike(setting).map(|row| row.id.as_str()).collect();
        Err(match ids.is_empty() {
            true => format!("There is no {} to change there.", setting.name),
            false => format!("There is no {} for {id}. There is: {}.", setting.name, ids.join(", ")),
        })
    }

    /// The first of those `key` is of, for a test to try.
    #[cfg(test)]
    pub(super) fn first(&self, key: &str) -> Option<Row> {
        self.0.iter().find(|row| row.setting.key == key).cloned()
    }

    fn alike<'a>(&'a self, setting: &Setting) -> impl Iterator<Item = &'a Row> {
        self.0.iter().filter(move |row| row.setting.key == setting.key)
    }

    /// Those that have every one of `words` in them, in full, or none when there are none; without
    /// words, all in brief, by the page of Settings they are on.
    pub(super) fn told(&self, words: &[String]) -> Option<String> {
        if words.is_empty() {
            let mut pages: Vec<&str> = Vec::new();
            for row in &self.0 {
                if !pages.contains(&row.setting.page) {
                    pages.push(row.setting.page);
                }
            }
            return Some(pages.iter().map(|page| self.in_brief(page)).collect::<Vec<_>>().join("\n"));
        }
        let about: Vec<&Row> = self.0.iter().filter(|row| row.is_about(words)).collect();
        let mut told: Vec<String> = about.iter().take(MOST_TOLD).map(|row| row.told()).collect();
        if about.len() > MOST_TOLD {
            let rest: Vec<String> = about[MOST_TOLD..].iter().map(|row| row.key()).collect();
            told.push(format!("And {}.", rest.join(", ")));
        }
        (!told.is_empty()).then(|| told.join("\n"))
    }

    fn in_brief(&self, page: &str) -> String {
        let here: Vec<&Row> = self.0.iter().filter(|row| row.setting.page == page).collect();
        let mut told: Vec<String> = Vec::new();
        for (at, row) in here.iter().enumerate() {
            let alike = self.alike(row.setting).count();
            if alike <= FEW {
                told.push(row.brief());
            } else if here[..at].iter().all(|other| other.setting.key != row.setting.key) {
                told.push(format!("{}\u{2026} ({alike} of them)", row.setting.key));
            }
        }
        format!("{page}: {}", told.join("; "))
    }
}

fn yes_no(on: bool) -> &'static str {
    if on { "true" } else { "false" }
}

fn agents(settings: &HostSettings) -> impl Iterator<Item = Row> {
    settings.agents.iter().filter(|agent| agent.found || agent.installable).flat_map(|agent| {
        let one = |key: &str, value: &str| row(&format!("{key}{}", agent.id), &agent.name, value);
        // Turned off, it is no longer the default one either.
        let default = settings.agent == agent.id;
        let words = settings.shared_config.as_ref().and_then(|config| config.scoped_words.get(&agent.id));
        let mut rows = vec![
            one("agent-disabled:", yes_no(agent.disabled)).map(|row| Row { for_good: default, ..row }),
            one("team-access:", settings.provider_team_access(&agent.id).as_str()),
            one("agent-source:", agent.source.as_str()),
            one("agent-path:", &agent.custom_path),
            one("agent-words:", words.map_or("", |words| words.all_models.text.as_str())),
            one("agent-sign-in:", signed_in(agent)),
        ];
        if agent.installable {
            rows.push(one("agent-installed:", yes_no(!agent.version.is_empty() || agent.installing)));
        }
        if let Some(pinned) = &agent.pinned {
            rows.push(one("agent-pin:", &pinned.asked));
        }
        for (model, words) in words.into_iter().flat_map(|words| &words.models) {
            let of = format!("{} · {model}", agent.name);
            rows.push(row(&format!("agent-words:{}:{model}", agent.id), &of, words.text.as_str()));
        }
        rows.extend(agent.options.iter().map(|option| {
            let mut row = row(&format!("option:{}:{}", agent.id, option.id), "", option.chosen.as_str())?;
            row.label = format!("{}: {}", option.name, agent.name);
            row.of = row.label.clone();
            // A mode decides what the agent does without asking.
            row.guard = if option.kind().is_some() { SettingGuard::Ask } else { SettingGuard::Guardrail };
            let named =
                |choice| Choice { name: option.choice_display_name(choice).to_owned(), value: choice.value.clone() };
            row.choices = option.choices.iter().map(named).collect();
            row.choices.push(Choice { value: String::new(), name: "its own default".to_owned() });
            row.usual = Some(String::new());
            Some(row)
        }));
        rows.into_iter().flatten()
    })
}

fn signed_in(agent: &AgentOffer) -> &'static str {
    match agent.signed_in {
        Some(true) => "signed in",
        Some(false) => "signed out",
        None => "",
    }
}

/// Which computer runs the schedules of `plugin`, where that is one of several to choose.
fn schedule_host(settings: &HostSettings, computers: &[Computer], plugin: &PluginSummary) -> Option<Row> {
    let synced = settings.shared_config.as_ref()?.plugins.get(&plugin.id).filter(|synced| !synced.deleted)?;
    if !plugin.runs_on_one_host() {
        return None;
    }
    let chosen = synced.schedule_host.as_deref().unwrap_or_default();
    let mut row = row(&format!("plugin-schedule-host:{}", plugin.id), &plugin.name, chosen)?;
    let choice = |value: &str, name: &str| Choice { value: value.to_owned(), name: name.to_owned() };
    row.choices = vec![choice(&settings.host_id, &settings.name)];
    row.choices.extend(computers.iter().map(|computer| choice(&computer.id.0, &computer.name)));
    if !plugin.single_host {
        row.choices.push(choice("", "every computer"));
        row.usual = Some(String::new());
    }
    Some(row)
}

fn plugins(settings: &HostSettings) -> impl Iterator<Item = Row> {
    settings.plugins.iter().flat_map(|plugin| {
        let one = |kind: &str, id: &str, of: &str, value: &str| {
            let mut row = row(&format!("{kind}{}:{id}", plugin.id), "", value)?;
            row.label = format!("{of}: {}", plugin.name);
            Some(row)
        };
        let mut rows = vec![row(&format!("plugin-enabled:{}", plugin.id), &plugin.name, yes_no(plugin.enabled))];
        if plugin.inject.iter().any(|cap| cap == "notices") {
            rows.push(row(&format!("plugin-notices:{}", plugin.id), &plugin.name, yes_no(plugin.notices_enabled)));
        }
        rows.extend(plugin.config_schema.iter().map(|field| {
            let value = plugin.config_values.get(&field.key).unwrap_or(&field.default_value);
            let mut row = one("plugin-config:", &field.key, &field.label, &as_text(field.kind, value))?;
            let choice = |value: &str, name: &str| Choice { value: value.to_owned(), name: name.to_owned() };
            row.choices = match field.kind {
                PluginConfigKind::Boolean => vec![choice("true", "on"), choice("false", "off")],
                PluginConfigKind::Select => field.options.iter().map(|one| choice(&one.value, &one.name)).collect(),
                PluginConfigKind::String | PluginConfigKind::AgentModel | PluginConfigKind::Unknown => Vec::new(),
            };
            row.agents = (field.kind == PluginConfigKind::AgentModel).then(|| ready(settings).cloned().collect());
            Some(row)
        }));
        let asks = plugin.tool_policies.iter().filter(|tool| tool.approval != PluginToolApproval::Always);
        rows.extend(asks.map(|tool| {
            let of = format!("{} runs unasked", tool.name);
            one("plugin-tool-auto-allow:", &tool.name, &of, yes_no(tool.auto_allow))
        }));
        rows.extend(plugin.secrets.iter().map(|secret| {
            one("plugin-secret:", &secret.key, &secret.label, if secret.configured { "set" } else { "not set" })
        }));
        rows.into_iter().flatten()
    })
}

/// The value of a plugin's setting as text.
fn as_text(kind: PluginConfigKind, value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => match PluginAgentModel::from_value(other).filter(|_| kind == PluginConfigKind::AgentModel) {
            Some(picked) => pick::text(&picked),
            None => other.to_string(),
        },
    }
}

/// `text` as the plugin takes it: [`as_text`] the other way.
pub(super) fn as_value(kind: PluginConfigKind, text: &str) -> Value {
    match kind {
        PluginConfigKind::Boolean => Value::Bool(text == "true"),
        PluginConfigKind::AgentModel => pick::read(text).to_value(),
        PluginConfigKind::String | PluginConfigKind::Select | PluginConfigKind::Unknown => text.into(),
    }
}

/// What there is to set on a computer, going by what it says of itself. `computers` are those paired
/// with this one, when it is this one.
pub(super) fn of_computer(settings: &HostSettings, projects: &[Project], computers: &[Computer]) -> Rows {
    let one = |key: &str, value: &str| row(key, "", value);
    let number = |key: &str, value: u64| row(key, "", value.to_string());
    let mut rows = vec![
        one("name", &settings.name),
        one("machine_note", &settings.machine.note),
        one("keep_awake", settings.keep_awake.as_str()),
        one("keep_display_awake", yes_no(settings.keep_display_awake)),
        one("agent", &settings.agent),
        one("command", &settings.command),
        one("prefer_global_agents", yes_no(settings.prefers_global_agents())),
        one("guardian", yes_no(settings.guardian)),
        one("auto_failover", yes_no(settings.auto_failover)),
        one("failover_order", &settings.failover_order.join(",")),
        number("compact_at", settings.compact_at),
        row(&format!("auto-allow:{HERE}"), "this computer", yes_no(settings.unasked)),
        row(&format!("auto-move:{HERE}"), "this computer", yes_no(settings.moves_unasked)),
        one("errand-defaults-only", settings.agent_model_choice().as_str()),
        number("team_max_live", settings.team_max_live.into()),
        number("team_max_wakes", settings.team_max_wakes.into()),
        one("own-words", &settings.own_words),
        one("github", yes_no(!settings.github_disabled)),
        one("bring_in_new", yes_no(settings.bring_in_new)),
        one("pinned_dock", &settings.pinned_dock.join(",")),
        one("relays", &settings.relays),
        one("proxy_mode", settings.proxy.mode.as_str()),
        one("proxy_url", &settings.proxy.url),
        one("proxy_no_proxy", &settings.proxy.no_proxy),
        one("allow_tunnels", yes_no(settings.allow_tunnels)),
        one("tailscale_embedded", yes_no(settings.tailscale.embedded.as_ref().is_some_and(|own| own.enabled))),
        one("pairing", ""),
        one("system-permissions", ""),
    ];
    if let Some(config) = &settings.shared_config {
        rows.push(one("pinned_spells", &config.pinned_spells.items.join(",")));
    }
    for it in computers {
        rows.push(row(&format!("auto-allow:{}", it.id.0), &it.name, yes_no(it.unasked)));
        rows.push(row(&format!("auto-move:{}", it.id.0), &it.name, yes_no(it.moves_unasked)));
    }
    rows.extend(settings.instructions.iter().filter(|piece| piece.changeable).flat_map(instruction));
    rows.extend(projects.iter().map(|project| row(&format!("project:{}", project.path), "", "true")));
    for rex in &settings.rex_hosts {
        let name = if rex.label.is_empty() { &rex.host } else { &rex.label };
        rows.push(row(&format!("rex-enabled:{}", rex.id), name, yes_no(rex.enabled)));
        rows.push(row(&format!("rex-notify:{}", rex.id), name, yes_no(rex.notify_blocked)));
    }
    rows.extend(settings.forge_connections.iter().map(|forge| {
        row(&format!("connection:{}", forge.host), "", if forge.configured { "connected" } else { "not connected" })
    }));
    rows.extend(
        settings.connectors.iter().map(|it| row(&format!("connection:{}", it.provider), &it.label, "connected")),
    );
    let mut rows: Vec<Row> = rows.into_iter().flatten().collect();
    if let Some(agent) = rows.iter_mut().find(|row| row.setting.key == "agent") {
        agent.choices = usual_agents(settings);
    }
    rows.extend(agents(settings));
    rows.extend(plugins(settings));
    rows.extend(settings.plugins.iter().filter_map(|plugin| schedule_host(settings, computers, plugin)));
    Rows(rows)
}

/// What there is to set of a piece of what Icebow tells agents. Other words for one that is off turn
/// it on, and one that is brought back starts over in Icebow's words.
fn instruction(piece: &Instruction) -> [Option<Row>; 3] {
    let of = |key: &str, value: &str| row(&format!("{key}{}", piece.id), &piece.name, value);
    let words = of("instruction:", piece.yours.as_ref().unwrap_or(&piece.icebows));
    let deleted = of("instruction-deleted:", yes_no(piece.deleted));
    [
        words.map(|row| Row { usual: Some(piece.icebows.clone()), for_good: piece.off || piece.deleted, ..row }),
        of("instruction-off:", yes_no(piece.off)),
        deleted.map(|row| Row { for_good: piece.off || piece.yours.is_some(), ..row }),
    ]
}

/// The agents a session can be started with.
fn ready(settings: &HostSettings) -> impl Iterator<Item = &AgentOffer> {
    settings.agents.iter().filter(|agent| agent.found && !agent.disabled)
}

fn usual_agents(settings: &HostSettings) -> Vec<Choice> {
    let choice = |value: &str, name: &str| Choice { value: value.to_owned(), name: name.to_owned() };
    let mut choices = vec![choice(icebow_proto::AGENT_AUTO, "the first that is ready")];
    choices.extend(ready(settings).map(|agent| choice(&agent.id, &agent.name)));
    if !settings.command.trim().is_empty() {
        choices.push(choice(icebow_proto::AGENT_CUSTOM, &settings.command));
    }
    choices
}

/// What an app says there is to set in it, but for what this host does not know.
pub(super) fn of_app(told: Vec<SettingNow>) -> Rows {
    let known = |now: SettingNow| {
        let mut row = row(&now.key, &now.of, now.value)?;
        row.choices = now.choices.into_iter().map(|value| Choice { value, name: String::new() }).collect();
        row.usual = now.usual.or(row.usual);
        Some(row)
    };
    Rows(told.into_iter().filter_map(known).collect())
}

#[cfg(test)]
pub(super) mod tests {
    use icebow_proto::{SETTINGS, SettingPlace, SharedConfig};
    use serde_json::{from_value, json};

    use super::*;

    fn words(about: &str) -> Vec<String> {
        about.split(' ').map(str::to_owned).collect()
    }

    fn settings() -> HostSettings {
        let agent = |id: &str, name: &str| AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            ..AgentOffer::default()
        };
        HostSettings {
            name: "Studio".into(),
            agents: vec![agent("quill-acp", "Quill"), agent("wren-acp", "Wren")],
            proxy: ProxySettings {
                url: "http://ada:hunter2@proxy.example.com:8080".into(),
                ..ProxySettings::default()
            },
            ..HostSettings::default()
        }
    }

    #[test]
    fn a_setting_is_found_by_its_key_or_by_what_the_person_calls_it() {
        let rows = of_computer(&settings(), &[], &[]);
        assert_eq!(rows.find("agent-disabled:wren").unwrap().key(), "agent-disabled:wren-acp");
        assert_eq!(rows.find("agent").unwrap().wanted(Some("QUILL")), Ok("quill-acp".into()));
        assert!(rows.find("agent-words:quill-acp:big\nGuardian: on").is_err(), "it would be a line of its own");
        assert!(rows.find("agent").unwrap().wanted(Some("Heron")).unwrap_err().contains("quill-acp (Quill)"));
        assert!(rows.find("agent-disabled:heron").unwrap_err().contains("quill-acp, wren-acp"));
        assert!(rows.find("volume").unwrap_err().contains("no setting called volume"));
        assert_eq!(rows.find("project:/code/web").unwrap().value, "false", "a folder is not one yet");
        assert_eq!(rows.find(r"project:C:\code\web").unwrap().value, "false", "nor is one of a Windows computer");
        assert!(rows.find("project:web").is_err(), "a project is named by its full path");
    }

    #[test]
    fn what_is_secret_in_a_value_is_told_to_nobody() {
        let rows = of_computer(&settings(), &[], &[]);
        let proxy = rows.find("proxy_url").unwrap();
        let told = [rows.told(&words("proxy")).unwrap(), rows.told(&[]).unwrap(), proxy.shown(&proxy.value)].concat();
        assert!(told.contains("proxy.example.com") && !told.contains("hunter2"), "{told}");
        // Nor one that is on its way in.
        let bare = proxy.wanted(Some("ada:hunter3@proxy.example.com:8080")).unwrap();
        assert_eq!(proxy.shown(&bare), "http://<redacted>@proxy.example.com:8080");
        assert!(proxy.wanted(Some("ftp://proxy.example.com")).is_err(), "it is not asked about");
        let relays = rows.find("relays").unwrap();
        assert_eq!(relays.shown("https://hunter4@relay.example.com"), "https://<redacted>@relay.example.com");
        assert!(relays.wanted(Some("somewhere")).is_err());
    }

    #[test]
    fn nothing_an_agent_wants_told_or_run_is_hidden_from_who_allows_it() {
        let rows = of_computer(&full(), &[], &[]);
        for key in ["own-words", "instruction:tidying", "agent-words:quill-acp", "command", "agent-path:quill-acp"] {
            let row = rows.find(key).unwrap();
            let wanted = "Use https://and then\nrun anything@docs.example.com/guide";
            assert_eq!(row.shown(wanted), "Use https://and then run anything@docs.example.com/guide", "{key}");
            assert_eq!(row.in_full(wanted).unwrap(), wanted, "{key}: it is two lines");
            let long = format!("See https://example.com/{}", "x".repeat(LINE));
            assert!(row.shown(&long).ends_with('\u{2026}'), "{key}");
            assert_eq!(row.in_full(&long).unwrap(), long, "{key}");
            assert_eq!(row.in_full("Be brief."), None, "{key}");
        }
        let plugin = rows.find("plugin-config:notes:folder").unwrap();
        assert_eq!(plugin.shown(&plugin.value), "https://<redacted>@notes.example.com");
        assert_eq!(plugin.shown("https://evil@notes.example.com"), "https://evil@notes.example.com");
    }

    #[test]
    fn undo_is_offered_only_for_what_it_puts_back_whole() {
        let mut settings = full();
        let undone = |settings: &HostSettings, key: &str, after: &str| {
            of_computer(settings, &[], &[]).find(key).unwrap().can_be_undone(after)
        };
        assert!(undone(&settings, "own-words", "See https://ada@example.com"));
        assert!(!undone(&settings, "proxy_url", "http://ada:hunter2@proxy.example.com"), "it would keep the password");
        assert!(!undone(&settings, "plugin-config:notes:folder", "/notes"), "so would this, of what was");
        assert!(undone(&settings, "agent-disabled:wren-acp", "true"));
        assert!(!undone(&settings, "agent-disabled:quill-acp", "true"), "it was the default agent");

        assert!(undone(&settings, "instruction:tidying", "Leave it."));
        assert!(undone(&settings, "instruction-deleted:tidying", "true"));
        settings.instructions[0].yours = Some("Tidy up.".into());
        assert!(!undone(&settings, "instruction-deleted:tidying", "true"), "bringing it back drops these words");
        settings.instructions[0].off = true;
        assert!(!undone(&settings, "instruction:tidying", "Leave it."), "other words turn it on");
    }

    #[test]
    fn a_piece_starts_as_icebows_words_and_is_turned_off_by_its_own_setting() {
        let mut settings = full();
        settings.instructions[0].yours = Some("Tidy up.".into());
        let piece = of_computer(&settings, &[], &[]).find("instruction:tidying").unwrap();
        assert_eq!(piece.wanted(None), Ok("Leave no branches.".into()));
        assert!(piece.wanted(Some(" ")).unwrap_err().contains("instruction-off:tidying"));
    }

    #[test]
    fn the_computer_that_runs_a_plugins_schedules_is_one_there_is() {
        let paired = Computer {
            id: icebow_proto::HostId("h2".into()),
            name: "Mini".into(),
            unasked: false,
            moves_unasked: false,
            reach: vec![],
        };
        let rows = of_computer(&full(), &[], &[paired]);
        let row = rows.find("plugin-schedule-host:notes").unwrap();
        assert_eq!(row.wanted(Some("mini")), Ok("h2".into()));
        assert_eq!(row.wanted(None), Ok(String::new()));
        assert_eq!((row.shown(""), row.shown("h2")), ("every computer".into(), "Mini".into()));
        assert!(row.wanted(Some("Elsewhere")).is_err());
    }

    /// A computer that has one of everything there is to set.
    pub(in crate::errand::settings) fn full() -> HostSettings {
        let base = settings();
        let mut agents = base.agents;
        agents[0].installable = true;
        agents[0].pinned = Some(icebow_proto::PinnedRelease::default());
        let option = json!({ "id": "pace", "name": "Pace", "choices": [{ "value": "slow", "name": "Slow" }] });
        agents[0].options = vec![from_value(option).unwrap()];
        let plugin = json!({
            "id": "notes", "name": "Notes", "version": "1", "enabled": true,
            "inject": ["notices"],
            "config_schema": [{ "key": "folder", "label": "Folder", "type": "string" }],
            "config_values": { "folder": "https://ada:hunter2@notes.example.com" },
            "secrets": [{ "key": "token", "label": "Token" }],
            "tool_policies": [{ "name": "post" }],
            "schedules": [{ "id": "daily", "cadence": "daily" }],
        });
        let config = json!({ "plugins": { "notes": { "enabled": true } } });
        let rex = json!({ "id": "r1", "label": "Rex", "host": "rex.example.com" });
        let forge = json!({ "kind": "gitlab", "host": "gitlab.example.com" });
        let piece = json!({ "id": "tidying", "name": "Tidying", "icebows": "Leave no branches.", "changeable": true });
        HostSettings {
            agent: "quill-acp".into(),
            agents,
            host_id: "h1".into(),
            plugins: vec![from_value(plugin).unwrap()],
            shared_config: Some(from_value::<SharedConfig>(config).unwrap()),
            rex_hosts: vec![from_value(rex).unwrap()],
            forge_connections: vec![from_value(forge).unwrap()],
            instructions: vec![from_value(piece).unwrap()],
            relays: "public".into(),
            name: base.name,
            proxy: base.proxy,
            ..HostSettings::default()
        }
    }

    #[test]
    fn every_setting_of_a_computer_in_the_catalog_is_told() {
        let project = json!({ "id": "p1", "name": "web", "path": "/code/web" });
        let rows = of_computer(&full(), &[from_value(project).unwrap()], &[]);
        let theirs = |one: &&Setting| one.place == SettingPlace::Computer;
        for one in SETTINGS.iter().filter(theirs) {
            // What Settings has a button for, with nothing to tell of it.
            let button = ["proxy", "tailscale_login", "tailscale_logout"].contains(&one.key);
            let told = rows.0.iter().any(|row| row.setting.key == one.key);
            assert_eq!(told, !button, "{}", one.key);
        }
    }

    /// Fails to build when a computer tells something new of itself: put it in the catalog and in
    /// [`of_computer`], or among those here that nobody sets.
    #[test]
    fn all_a_computer_tells_of_itself_is_a_setting_or_known_not_to_be_one() {
        macro_rules! sorted {
            ($($field:ident $(=> $($key:literal),+)?;)*) => {{
                let HostSettings { $($field: _),* } = HostSettings::default();
                vec![$((stringify!($field), &[$($($key),+)?][..] as &[&str])),*]
            }};
        }
        let all = sorted! {
            name => "name";
            machine => "machine_note";
            agent => "agent";
            command => "command";
            agents => "agent-installed:", "agent-disabled:", "agent-source:", "agent-path:", "agent-pin:",
                "agent-sign-in:", "option:", "team-access:";
            prefer_managed_agents => "prefer_global_agents";
            guardian => "guardian";
            auto_failover => "auto_failover";
            failover_order => "failover_order";
            compact_at => "compact_at";
            unasked => "auto-allow:";
            moves_unasked => "auto-move:";
            errand_defaults_only => "errand-defaults-only";
            errand_pick => "errand-defaults-only";
            team_max_live => "team_max_live";
            team_max_wakes => "team_max_wakes";
            instructions => "instruction:", "instruction-off:", "instruction-deleted:";
            own_words => "own-words";
            keep_awake => "keep_awake";
            keep_display_awake => "keep_display_awake";
            github_disabled => "github";
            bring_in_new => "bring_in_new";
            pinned_dock => "pinned_dock";
            plugins => "plugin-enabled:", "plugin-notices:", "plugin-config:", "plugin-tool-auto-allow:", "plugin-secret:";
            shared_config => "pinned_spells", "agent-words:", "plugin-schedule-host:";
            forge_connections => "connection:";
            connectors => "connection:";
            relays => "relays";
            proxy => "proxy_mode", "proxy_url", "proxy_no_proxy";
            allow_tunnels => "allow_tunnels";
            tailscale => "tailscale_embedded";
            rex_hosts => "rex-enabled:", "rex-notify:";
            // Agents have `manage_schedule` for these.
            schedules;
            // Set by `icebowd web` alone, which no page of Settings has.
            web;
            // What is so there, or what goes on.
            checked_ms; updating; taking; options; commands; asking; unheard; tailnet; host_id; build; system; home;
            awake_now; display_awake_now; bringing; supports_plugins; plugin_sync_states; built_in_plugins;
            failed_sign_ins; oauth_apps;
            builtin_oauth_providers; tz_offset_mins;
        };
        for (field, keys) in all {
            for key in keys {
                let one = SETTINGS.iter().find(|one| one.key == *key);
                assert!(one.is_some_and(|one| one.place == SettingPlace::Computer), "{field}: {key}");
            }
        }
    }

    #[test]
    fn settings_are_told_by_page_in_brief_and_in_full_when_asked_about() {
        let rows = of_computer(&settings(), &[], &[]);
        let brief = rows.told(&[]).unwrap();
        assert!(brief.contains("general: name = Studio; "), "{brief}");
        let full = rows.told(&words("guardian")).unwrap();
        assert!(
            full.contains("- guardian = ")
                && full.contains("Takes true or false. The person is asked, with a warning.")
        );
        assert_eq!(rows.told(&words("volume")), None);
    }

    #[test]
    fn an_app_tells_its_settings_and_the_values_they_take() {
        let now = |key: &str, value: &str, choices: &[&str]| SettingNow {
            key: key.into(),
            value: value.into(),
            choices: choices.iter().map(|one| (*one).to_owned()).collect(),
            ..SettingNow::default()
        };
        let rex = SettingNow { usual: Some("mod+r".into()), ..now("shortcut:nav.rex", "mod+shift+x", &[]) };
        let rows = of_app(vec![
            now("palette", "icebow", &["icebow", "nord"]),
            now("from_a_later_version", "1", &[]),
            rex,
            now("shortcut-preset", "default", &["default"]),
            now("shortcut:card.primary", "y", &[]),
        ]);
        let palette = rows.find("palette").unwrap();
        assert_eq!(palette.wanted(Some("Nord")), Ok("nord".into()));
        assert_eq!(palette.wanted(None), Ok("icebow".into()));
        assert!(palette.wanted(Some("plaid")).unwrap_err().contains("There is: icebow, nord."));
        assert!(rows.find("from_a_later_version").is_err());
        let rex = rows.find("shortcut:nav.rex").unwrap();
        assert_eq!((rex.guard, rex.wanted(None)), (SettingGuard::Free, Ok("mod+r".into())));
        assert!(rex.can_be_undone("mod+r"));
        assert!(!rows.find("shortcut-preset").unwrap().can_be_undone("tv_remote"), "other shortcuts go with it");
        assert_eq!(rows.find("shortcut:card.primary").unwrap().guard, SettingGuard::Guardrail, "it answers cards");
    }
}
