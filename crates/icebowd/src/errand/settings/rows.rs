//! The settings there are on a computer or in an app, each with its value now.

use icebow_proto::{
    AgentOffer, Computer, HostSettings, PluginConfigKind, PluginSummary, PluginToolApproval, Project, ProxySettings,
    Setting, SettingGuard, SettingKind, SettingNow, SettingPlace, setting,
};
use serde_json::Value;

/// How much of a value is said on one line, in characters.
const LINE: usize = 100;
/// How many settings are told in full at once.
const MOST_TOLD: usize = 40;
/// How many of one kind are listed one by one in brief.
const FEW: usize = 6;
/// What `auto-allow:` calls the computer itself.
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
    choices: Vec<Choice>,
    pub(super) guard: SettingGuard,
}

impl Row {
    fn new(setting: &'static Setting, id: &str, of: &str, value: impl Into<String>) -> Self {
        let of = if of.is_empty() { id } else { of };
        let label = if of.is_empty() { setting.name.to_owned() } else { format!("{}: {of}", setting.name) };
        // The keys that answer an agent's requests are not its own to choose.
        let guard = match setting.guard {
            SettingGuard::Free if setting.key == "shortcut:" && id.starts_with("card.") => SettingGuard::Ask,
            guard => guard,
        };
        Self { setting, id: id.to_owned(), of: of.to_owned(), label, value: value.into(), choices: Vec::new(), guard }
    }

    pub(super) fn key(&self) -> String {
        format!("{}{}", self.setting.key, self.id)
    }

    fn is(&self, setting: &Setting, id: &str) -> bool {
        self.setting.key == setting.key && (self.id == id || self.of.eq_ignore_ascii_case(id))
    }

    /// `value` as it is said to the person and to agents, on one line and without what is secret.
    pub(super) fn shown(&self, value: &str) -> String {
        if let Some(choice) = self.choices.iter().find(|choice| choice.value == value && !choice.name.is_empty()) {
            return choice.name.clone();
        }
        match self.setting.kind {
            SettingKind::Switch if value == "true" => "on".to_owned(),
            SettingKind::Switch => "off".to_owned(),
            _ if value.is_empty() => "not set".to_owned(),
            _ if value.contains("://") => ProxySettings::redact_url(value),
            _ => {
                let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
                match line.char_indices().nth(LINE) {
                    Some((cut, _)) => format!("{}\u{2026}", &line[..cut]),
                    None => line,
                }
            }
        }
    }

    /// `value` in full, when a line of it does not say it all.
    pub(super) fn in_full<'a>(&self, value: &'a str) -> Option<&'a str> {
        let whole = value.chars().count() <= LINE && !value.contains('\n');
        (!whole && !value.contains("://")).then_some(value)
    }

    /// `asked` as this setting keeps it: `None` for what it starts as, where only its app knows that.
    pub(super) fn wanted(&self, asked: Option<&str>) -> Result<Option<String>, String> {
        let Some(asked) = asked else {
            return match (self.setting.usual, self.setting.place) {
                (Some(usual), _) => Ok(Some(usual.to_owned())),
                (None, SettingPlace::Device) => Ok(None),
                (None, _) if self.setting.key == "option:" => Ok(Some(String::new())),
                (None, _) => Err(format!("Say what {} should be.", self.label)),
            };
        };
        if !self.choices.is_empty() && !matches!(self.setting.kind, SettingKind::List | SettingKind::Switch) {
            let asked = asked.trim();
            let same = |known: &str| known.eq_ignore_ascii_case(asked);
            let found = self.choices.iter().find(|choice| same(&choice.value));
            let found = found.or_else(|| self.choices.iter().find(|choice| same(&choice.name)));
            return match found {
                Some(choice) => Ok(Some(choice.value.clone())),
                None => Err(format!("{} cannot be {asked}. There is: {}.", self.label, self.told_choices())),
            };
        }
        self.setting.clean(asked).map(Some)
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
            _ if self.value.contains("://") => ProxySettings::redact_url(&self.value),
            _ => self.value.clone(),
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
        let takes = if self.choices.is_empty() { self.setting.takes() } else { self.told_choices() };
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
        let agent = |id: &str| self.0.iter().any(|row| row.setting.key == "agent-words:" && row.id == id);
        let open = match setting.key {
            "project:" => std::path::Path::new(id).is_absolute() || id.contains(":\\"),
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
        let words = settings.shared_config.as_ref().and_then(|config| config.scoped_words.get(&agent.id));
        let mut rows = vec![
            one("agent-disabled:", yes_no(agent.disabled)),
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

fn plugins(plugins: &[PluginSummary]) -> impl Iterator<Item = Row> {
    plugins.iter().flat_map(|plugin| {
        let one = |kind: &str, id: &str, of: &str, value: &str| {
            let mut row = row(&format!("{kind}{}:{id}", plugin.id), "", value)?;
            row.label = format!("{of}: {}", plugin.name);
            Some(row)
        };
        let mut rows = vec![row(&format!("plugin-enabled:{}", plugin.id), &plugin.name, yes_no(plugin.enabled))];
        rows.extend(plugin.config_schema.iter().map(|field| {
            let value = plugin.config_values.get(&field.key).unwrap_or(&field.default_value);
            let mut row = one("plugin-config:", &field.key, &field.label, &as_text(value))?;
            let choice = |value: &str, name: &str| Choice { value: value.to_owned(), name: name.to_owned() };
            row.choices = match field.kind {
                PluginConfigKind::Boolean => vec![choice("true", "on"), choice("false", "off")],
                PluginConfigKind::Select => field.options.iter().map(|one| choice(&one.value, &one.name)).collect(),
                PluginConfigKind::String | PluginConfigKind::Unknown => Vec::new(),
            };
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

fn as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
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
        one("agent", &settings.agent),
        one("command", &settings.command),
        one("prefer_global_agents", yes_no(settings.prefers_global_agents())),
        one("guardian", yes_no(settings.guardian)),
        one("auto_failover", yes_no(settings.auto_failover)),
        one("failover_order", &settings.failover_order.join(",")),
        number("compact_at", settings.compact_at),
        row(&format!("auto-allow:{HERE}"), "this computer", yes_no(settings.unasked)),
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
    rows.extend(computers.iter().map(|it| row(&format!("auto-allow:{}", it.id.0), &it.name, yes_no(it.unasked))));
    for piece in settings.instructions.iter().filter(|piece| piece.changeable) {
        let of = |key: &str, value: &str| row(&format!("{key}{}", piece.id), &piece.name, value);
        rows.push(of("instruction:", piece.yours.as_ref().unwrap_or(&piece.icebows)));
        rows.push(of("instruction-off:", yes_no(piece.off)));
        rows.push(of("instruction-deleted:", yes_no(piece.deleted)));
    }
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
    rows.extend(plugins(&settings.plugins));
    Rows(rows)
}

fn usual_agents(settings: &HostSettings) -> Vec<Choice> {
    let choice = |value: &str, name: &str| Choice { value: value.to_owned(), name: name.to_owned() };
    let ready = settings.agents.iter().filter(|agent| agent.found && !agent.disabled);
    let mut choices = vec![choice(icebow_proto::AGENT_AUTO, "the first that is ready")];
    choices.extend(ready.map(|agent| choice(&agent.id, &agent.name)));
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
        Some(row)
    };
    Rows(told.into_iter().filter_map(known).collect())
}

#[cfg(test)]
mod tests {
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
        assert_eq!(rows.find("agent").unwrap().wanted(Some("QUILL")), Ok(Some("quill-acp".into())));
        assert!(rows.find("agent").unwrap().wanted(Some("Heron")).unwrap_err().contains("quill-acp (Quill)"));
        assert!(rows.find("agent-disabled:heron").unwrap_err().contains("quill-acp, wren-acp"));
        assert!(rows.find("volume").unwrap_err().contains("no setting called volume"));
        assert_eq!(rows.find("project:/code/web").unwrap().value, "false", "a folder is not one yet");
        assert!(rows.find("project:web").is_err(), "a project is named by its full path");
    }

    #[test]
    fn what_is_secret_in_a_value_is_told_to_nobody() {
        let rows = of_computer(&settings(), &[], &[]);
        let proxy = rows.find("proxy_url").unwrap();
        let told = [rows.told(&words("proxy")).unwrap(), rows.told(&[]).unwrap(), proxy.shown(&proxy.value)].concat();
        assert!(told.contains("proxy.example.com") && !told.contains("hunter2"), "{told}");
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
        let rows = of_app(vec![
            now("palette", "icebow", &["icebow", "nord"]),
            now("from_a_later_version", "1", &[]),
            now("shortcut:nav.rex", "mod+shift+x", &[]),
            now("shortcut:card.primary", "y", &[]),
        ]);
        let palette = rows.find("palette").unwrap();
        assert_eq!(palette.wanted(Some("Nord")), Ok(Some("nord".into())));
        assert_eq!(palette.wanted(None), Ok(Some("icebow".into())));
        assert!(palette.wanted(Some("plaid")).unwrap_err().contains("There is: icebow, nord."));
        assert!(rows.find("from_a_later_version").is_err());
        assert_eq!(rows.find("shortcut:nav.rex").unwrap().guard, SettingGuard::Free);
        assert_eq!(rows.find("shortcut:nav.rex").unwrap().wanted(None), Ok(None), "only the app knows its default");
        assert_eq!(rows.find("shortcut:card.primary").unwrap().guard, SettingGuard::Ask, "it answers cards");
    }
}
