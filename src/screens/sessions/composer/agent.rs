//! Which agent takes what the line sends, and with which model and options: the chip in the line and
//! the menu it opens.

use crate::i18n::said;
use crate::i18n::tr;
use crate::{
    desk::Desk,
    ui::{AgentMenu, Choosable, Pick, Taker, quota_subtitle_for},
};
use icebow_proto::{Chosen, OptionKind, active_option_name};
use nsh_core::prelude::*;

pub(super) fn model_picks(options: &[icebow_proto::AgentOption]) -> (SharedString, Vec<Pick>) {
    let found = options.iter().find(|o| {
        o.category.eq_ignore_ascii_case("model")
            || o.id.eq_ignore_ascii_case("model")
            || o.name.eq_ignore_ascii_case("model")
    });
    match found {
        Some(opt) => (
            opt.id.clone().into(),
            opt.choices
                .iter()
                .map(|c| Pick { key: c.value.clone().into(), name: said(&c.name), about: said(&c.about) })
                .collect(),
        ),
        None => (SharedString::default(), Vec::new()),
    }
}

pub(super) fn active_model_name(options: &[icebow_proto::AgentOption], chosen: &[icebow_proto::Chosen]) -> String {
    options
        .iter()
        .find(|o| o.kind() == Some(OptionKind::Model))
        .map(|o| active_option_name(o, chosen))
        .unwrap_or_default()
}

pub(super) fn agent_takers(desk: Desk) -> Vec<Taker> {
    let host = desk.current();
    let now = host.now_ms();
    let preferred = host.preferred();
    let note_for = |agent: &icebow_proto::AgentOffer, chosen: bool| -> String {
        let model = active_model_name(&agent.options, if chosen { &preferred } else { &[] });
        agent.quota.as_ref().map(|q| quota_subtitle_for(q, &model, now)).unwrap_or_default()
    };
    // A session can go on with another agent, told what came before, which stops a turn it is in.
    if let Some(open) = host.open_session() {
        if !host.can_switch_agent() {
            return Vec::new();
        }
        let interrupts = host.switching_interrupts();
        let taker = |agent: icebow_proto::AgentOffer| {
            let chosen = agent.name == open.agent;
            let quota_note = note_for(&agent, chosen).into();
            let (model_option, models) = model_picks(&agent.options);
            Taker {
                key: agent.id.into(),
                name: agent.name.into(),
                chosen,
                interrupts: interrupts && !chosen,
                host: None,
                quota: agent.quota,
                quota_note,
                model_option,
                models,
            }
        };
        return host.agents().into_iter().map(taker).collect();
    }
    let auto_routing = desk.is_auto_routing();
    let local_agents = host.agents();
    let usual = host.settings().and_then(|settings| settings.taking);
    let next = host.next_agent().filter(|id| auto_routing || local_agents.iter().any(|agent| agent.id == *id));
    let synced_default = desk.synced_default_agent();
    let is_chosen = |agent: &icebow_proto::AgentOffer| -> bool {
        if let Some(next_id) = next.as_ref() {
            return *next_id == agent.id;
        }
        if let Some(default_id) = synced_default.as_ref()
            && auto_routing
        {
            return *default_id == agent.id;
        }
        usual.as_deref() == Some(agent.name.as_str())
    };
    let merged_fleet = if auto_routing {
        Some(desk.fleet_agents())
    } else if !host.chose_none() && desk.remote_attachment_host().is_none() {
        let fleet = desk.merged_project_fleet_agents();
        (!fleet.is_empty()).then_some(fleet)
    } else {
        None
    };
    if let Some(fleet) = merged_fleet {
        let current_home = host.place().home().clone();
        return fleet
            .into_iter()
            .map(|entry| {
                let agent = entry.offer;
                let chosen = (auto_routing || entry.best_home == current_home) && is_chosen(&agent);
                let base_quota = note_for(&agent, chosen);
                let host = (entry.best_home != current_home).then(|| entry.best_name.clone());
                let quota_note = if let Some(host_name) = host.as_ref() {
                    if base_quota.is_empty() {
                        host_name.clone()
                    } else {
                        SharedString::from(format!("{host_name} \u{00b7} {base_quota}"))
                    }
                } else {
                    base_quota.into()
                };
                let (model_option, models) = model_picks(&agent.options);
                Taker {
                    key: agent.id.into(),
                    name: agent.name.into(),
                    chosen,
                    interrupts: false,
                    host,
                    quota: agent.quota,
                    quota_note,
                    model_option,
                    models,
                }
            })
            .collect();
    }
    let taker = |agent: icebow_proto::AgentOffer| {
        let chosen = is_chosen(&agent);
        let quota_note = note_for(&agent, chosen).into();
        let (model_option, models) = model_picks(&agent.options);
        Taker {
            key: agent.id.into(),
            name: agent.name.into(),
            chosen,
            interrupts: false,
            host: None,
            quota: agent.quota,
            quota_note,
            model_option,
            models,
        }
    };
    local_agents.into_iter().map(taker).collect()
}

pub(super) fn take_agent(desk: Desk, key: &SharedString) -> bool {
    let mut host = desk.current();
    if host.open_session().is_some() {
        host.switch_agent(key, None);
        return true;
    }
    let auto_routing = untracked(|| desk.is_auto_routing());
    if auto_routing
        && let Some(target) = untracked(|| desk.routed_host_for(Some(key.as_str())))
        && target != host
    {
        desk.chat_on(&target);
        host = target;
    } else if untracked(|| !host.chose_none() && desk.remote_attachment_host().is_none()) {
        let target = untracked(|| {
            let fleet = desk.merged_project_fleet_agents();
            let entry = fleet.into_iter().find(|entry| entry.offer.id.eq_ignore_ascii_case(key.as_str()))?;
            (entry.best_home != *host.place().home())
                .then(|| desk.hosts().into_iter().find(|h| h.place().home() == &entry.best_home))
                .flatten()
        });
        if let Some(target) = target {
            if !desk.work_on_for_agent(&target) {
                return false;
            }
            host = target;
        }
    }
    let agents = untracked(|| host.agents());
    if !auto_routing && !agents.is_empty() && !agents.iter().any(|agent| agent.id == key.as_str()) {
        return false;
    }
    let usual = untracked(|| host.settings().and_then(|settings| settings.taking));
    let usual = agents.into_iter().find(|agent| Some(&agent.name) == usual.as_ref()).map(|agent| agent.id);
    host.choose_agent(Some(key.to_string()).filter(|key| Some(key) != usual.as_ref()));
    true
}

/// Takes the agent `key` set to the `model` of its option `option`.
pub(super) fn take_agent_with_model(desk: Desk, key: &SharedString, option: &SharedString, model: &SharedString) {
    let host = desk.current();
    if untracked(|| host.open_session()).is_some() {
        host.switch_agent(key, Some(Chosen { id: option.to_string(), value: model.to_string() }));
    } else if take_agent(desk, key) {
        desk.current().prefer(option, model);
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct ActiveComposerAgent {
    pub(super) id: Option<String>,
    pub(super) name: SharedString,
    pub(super) options: Vec<icebow_proto::AgentOption>,
    pub(super) preferred: Vec<icebow_proto::Chosen>,
    pub(super) needs_take_before_choose: bool,
}

/// Resolves the single active provider and its option catalog for the composer chip and menu so
/// the provider logo and displayed model/effort can never come from two different providers.
pub(super) fn active_composer_agent(desk: Desk) -> ActiveComposerAgent {
    let host = desk.current();
    if let Some(session) = host.open_session() {
        return ActiveComposerAgent {
            id: None,
            name: SharedString::from(session.agent),
            options: host.agent_options(),
            preferred: session.chosen,
            needs_take_before_choose: false,
        };
    }
    let settings = host.settings();
    let usual = settings.as_ref().and_then(|s| s.taking.clone());
    let next = host.next_agent();
    if desk.is_auto_routing() {
        let fleet = desk.fleet_agents();
        let synced_default = desk.synced_default_agent();
        let chosen_entry = fleet
            .iter()
            .find(|entry| {
                if let Some(next_id) = next.as_ref() {
                    *next_id == entry.offer.id
                } else if let Some(default_id) = synced_default.as_ref() {
                    *default_id == entry.offer.id
                } else {
                    usual.as_deref() == Some(entry.offer.name.as_str())
                }
            })
            .or_else(|| (fleet.len() == 1).then(|| &fleet[0]));
        if let Some(entry) = chosen_entry {
            let on_current = entry.best_home == *host.place().home();
            let host_matches = on_current
                && (next.as_deref() == Some(entry.offer.id.as_str())
                    || (next.is_none() && usual.as_deref() == Some(entry.offer.name.as_str())));
            let options = if host_matches { host.agent_options() } else { entry.offer.options.clone() };
            let preferred = if host_matches { host.preferred() } else { Vec::new() };
            return ActiveComposerAgent {
                id: Some(entry.offer.id.clone()),
                name: SharedString::from(entry.offer.name.clone()),
                options,
                preferred,
                needs_take_before_choose: !host_matches,
            };
        }
    }
    let enabled = host.agents();
    if let Some(agent) = next.as_deref().and_then(|id| enabled.iter().find(|a| a.id == id)) {
        return ActiveComposerAgent {
            id: Some(agent.id.clone()),
            name: SharedString::from(agent.name.clone()),
            options: host.agent_options(),
            preferred: host.preferred(),
            needs_take_before_choose: false,
        };
    }
    if let Some(usual_name) = usual {
        let id = enabled.iter().find(|a| a.name == usual_name).map(|a| a.id.clone());
        return ActiveComposerAgent {
            id,
            name: SharedString::from(usual_name),
            options: host.agent_options(),
            preferred: host.preferred(),
            needs_take_before_choose: false,
        };
    }
    if enabled.len() == 1 {
        let only = &enabled[0];
        return ActiveComposerAgent {
            id: Some(only.id.clone()),
            name: SharedString::from(only.name.clone()),
            options: only.options.clone(),
            preferred: Vec::new(),
            needs_take_before_choose: true,
        };
    }
    ActiveComposerAgent {
        id: None,
        name: SharedString::default(),
        options: Vec::new(),
        preferred: Vec::new(),
        needs_take_before_choose: false,
    }
}

pub(super) fn choosable_options(
    options: &[icebow_proto::AgentOption],
    preferred: &[icebow_proto::Chosen],
) -> Vec<Choosable> {
    options
        .iter()
        .map(|option| {
            let valid = |value: &String| {
                option.choices.is_empty() || option.choices.iter().any(|choice| choice.value == *value)
            };
            let named = |value: &str| {
                option
                    .choices
                    .iter()
                    .find(|choice| choice.value == value)
                    .map(|c| option.choice_display_name(c).to_owned())
            };
            let own =
                preferred.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone()).filter(valid);
            let usual = Some(option.chosen.clone()).filter(|usual| !usual.is_empty()).filter(valid);
            let chosen = own.clone().or(usual).unwrap_or_else(|| option.current.clone());
            let choices = option
                .choices
                .iter()
                .map(|c| Pick {
                    key: c.value.clone().into(),
                    name: said(option.choice_display_name(c)),
                    about: said(&c.about),
                })
                .collect();
            Choosable {
                key: option.id.clone().into(),
                name: option.name.clone().into(),
                category: option.category.clone().into(),
                says: said(&named(&chosen).unwrap_or_else(|| chosen.clone())),
                own: own.is_some(),
                default_value: option.current.clone().into(),
                choices,
                chosen: chosen.into(),
            }
        })
        .collect()
}

pub(super) fn agent_options(desk: Desk) -> Vec<Choosable> {
    let active = active_composer_agent(desk);
    choosable_options(&active.options, &active.preferred)
}

pub(super) fn choose_agent_option(desk: Desk, option: &SharedString, value: &SharedString) {
    let active = untracked(|| active_composer_agent(desk));
    if active.needs_take_before_choose
        && let Some(id) = active.id
        && !take_agent(desk, &SharedString::from(id))
    {
        return;
    }
    desk.current().prefer(option, value);
}

pub(super) fn agent_menu_title(desk: Desk) -> SharedString {
    if desk.current().open_session().is_some() {
        SharedString::default()
    } else {
        tr("app.sessions_composer.for_the_next_session")
    }
}

pub(super) fn agent(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let prefs = desk.prefs();
    let takers = move || agent_takers(desk);
    let take = move |key: &SharedString| {
        take_agent(desk, key);
    };
    let active = computed(move || active_composer_agent(desk));
    let all = move || active.with(|active| choosable_options(&active.options, &active.preferred));
    let title = move || agent_menu_title(desk);
    let named = move || active.with(|active| active.name.clone());
    let agent = move || match named() {
        name if name.is_empty() => tr("app.sessions_composer.agent"),
        name => name,
    };
    let shows = move || !named().is_empty() || takers().len() > 1 || !all().is_empty();
    when(shows, move || {
        AgentMenu {
            takers,
            on_take: take,
            title,
            options: all,
            on_open: move || host().look_settings(),
            on_choose: move |option: &SharedString, value: &SharedString| choose_agent_option(desk, option, value),
            on_pick_model: move |agent: &SharedString, option: &SharedString, model: &SharedString| {
                take_agent_with_model(desk, agent, option, model);
            },
            pinned: move || prefs.pinned(),
            on_pin: move |agent_key: &SharedString, model_key: &SharedString| prefs.toggle_pin(agent_key, model_key),
        }
        .build(agent)
    })
}

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use icebow_proto::{AgentOffer, AgentOption, Chosen, HostSettings, OptionChoice, SessionId, SessionState};
    use nsh_core::prelude::*;

    use super::{agent_takers, choosable_options};
    use crate::{desk::Desk, screens::sessions::inbox::gone};

    /// Says which agents a session can go on with: while it rests, while it works, and while it works
    /// on a host that switches in the middle of a turn. One that stops the turn is marked.
    #[component]
    fn SwitchHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-switch-older-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let offer = |id: &str, name: &str| AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            ..AgentOffer::default()
        };
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            agents: vec![offer("ink-acp", "Ink"), offer("quill-acp", "Quill")],
            ..HostSettings::default()
        })));
        let id = SessionId("w-older1".into());
        let is = |state| {
            let session = icebow_proto::SessionSummary { state, agent: "Quill".into(), ..gone(&id) };
            host.hear_for_test(Update::Sessions(vec![session]));
        };
        let offered = || {
            let name = |taker: crate::ui::Taker| format!("{}{}", taker.name, if taker.interrupts { "!" } else { "" });
            untracked(|| agent_takers(desk)).into_iter().map(name).collect::<Vec<_>>().join(" ")
        };
        is(SessionState::Done);
        host.open(&id);
        let rests = offered();
        is(SessionState::Running);
        let older = offered();
        host.hear_for_test(Update::SwitchesMidTurn(true));
        let newer = offered();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text(format!("[{rests}] [{older}] [{newer}]")))
    }

    #[test]
    fn a_host_too_old_to_switch_in_the_middle_of_a_turn_offers_other_agents_between_turns_only() {
        use nsh_engine::{EngineConfig, Root};
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(Root::of::<SwitchHarness>())).expect("the app starts");
        app.wait_for("text:[Ink Quill] [] [Ink! Quill]").unwrap();
    }

    #[test]
    fn choosable_options_ignores_foreign_model_override_from_another_provider() {
        let options = vec![
            AgentOption {
                id: "model".into(),
                name: "Model".into(),
                about: String::new(),
                category: "model".into(),
                choices: vec![
                    OptionChoice { value: "gemini-neon".into(), name: "Gemini Neon".into(), about: String::new() },
                    OptionChoice { value: "gemini-carbon".into(), name: "Gemini Carbon".into(), about: String::new() },
                ],
                current: "gemini-neon".into(),
                chosen: "gemini-carbon".into(),
            },
            AgentOption {
                id: "thought_level".into(),
                name: "Thinking".into(),
                about: String::new(),
                category: "thought_level".into(),
                choices: vec![OptionChoice { value: "high".into(), name: "High".into(), about: String::new() }],
                current: "high".into(),
                chosen: String::new(),
            },
        ];
        let stale_claude = vec![
            Chosen { id: "model".into(), value: "sonnet".into() },
            Chosen { id: "thought_level".into(), value: "high".into() },
        ];

        let built = choosable_options(&options, &stale_claude);
        assert_eq!(built[0].chosen.as_str(), "gemini-carbon");
        assert_eq!(built[0].says.as_str(), "Gemini Carbon");
        assert!(!built[0].own);
        assert_eq!(built[1].says.as_str(), "High");
        assert!(built[1].own);
    }

    #[test]
    fn changing_model_branch_or_repo_does_not_cancel_unrelated_composer_selections() -> Result<(), String> {
        use std::sync::{Mutex, OnceLock};

        use icebow_client::{Link, Update};
        use icebow_proto::{AgentOffer, Branching, ForgeKind, ForgeRemote, HostSettings, Project, ProjectId};
        use nsh_core::prelude::*;
        use nsh_engine::{EngineConfig, Points, Root};
        use nsh_testing::Headless;

        use super::{agent_takers, choose_agent_option, take_agent};
        use crate::desk::Desk;

        type BenchOutcome = Mutex<Option<Result<(), String>>>;
        static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
        let result = RESULT.get_or_init(|| Mutex::new(None));
        *result.lock().unwrap() = None;

        fn make_project(id: &str, name: &str, slug: Option<&str>, branch: Option<&str>) -> Project {
            Project {
                id: ProjectId(id.into()),
                name: name.into(),
                path: format!("/code/{name}"),
                repository: true,
                branch: branch.map(str::to_owned),
                github: slug.is_some(),
                github_repo: slug.map(str::to_owned),
                forge: slug.map(|_| ForgeKind::GitHub),
                forge_host: slug.map(|_| "github.com".into()),
                forge_repo: slug.map(str::to_owned),
                added_ms: 0,
                logo: None,
                managed: false,
            }
        }

        fn make_option(id: &str, category: &str, choices: &[(&str, &str)], current: &str, chosen: &str) -> AgentOption {
            AgentOption {
                id: id.into(),
                name: id.into(),
                about: String::new(),
                category: category.into(),
                choices: choices
                    .iter()
                    .map(|(v, n)| OptionChoice { value: (*v).into(), name: (*n).into(), about: String::new() })
                    .collect(),
                current: current.into(),
                chosen: chosen.into(),
            }
        }

        #[component]
        fn ComposerIsolationBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let root = std::env::temp_dir().join(format!("icebow-composer-isolation-{}", std::process::id()));
                let mac_home = root.join("mac");
                let pc_home = root.join("pc");
                let _ = std::fs::remove_dir_all(&root);
                let _ = std::fs::create_dir_all(&mac_home);
                let _ = std::fs::create_dir_all(&pc_home);

                let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                let hosts = desk.hosts();
                let (mac, pc) = (hosts[0], hosts[1]);

                let codex_mac_opts = vec![
                    make_option("model", "model", &[("gpt-5.2", "GPT 5.2"), ("gpt-5.4", "GPT 5.4")], "gpt-5.2", ""),
                    make_option("effort", "effort", &[("medium", "Medium"), ("high", "High")], "medium", ""),
                ];
                let codex_pc_opts = vec![
                    make_option(
                        "model",
                        "model",
                        &[("gpt-5.2", "GPT 5.2"), ("gpt-5.4", "GPT 5.4")],
                        "gpt-5.2",
                        "gpt-5.4",
                    ),
                    make_option("effort", "effort", &[("medium", "Medium"), ("high", "High")], "medium", "high"),
                ];
                let agy_opts = vec![make_option(
                    "model",
                    "model",
                    &[("gemini-neon", "Gemini Neon"), ("gemini-carbon", "Gemini Carbon")],
                    "gemini-neon",
                    "",
                )];
                let claude_opts =
                    vec![make_option("model", "model", &[("sonnet", "Sonnet 5.6"), ("opus", "Opus")], "sonnet", "")];

                mac.hear_for_test(Update::Link(Link::Connected));
                pc.hear_for_test(Update::Link(Link::Connected));
                mac.hear_for_test(Update::ChoosesBranches(true));
                pc.hear_for_test(Update::ChoosesBranches(true));
                mac.hear_for_test(Update::SupportsManagedRepos(true));
                pc.hear_for_test(Update::SupportsManagedRepos(false));

                mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                    taking: Some("Antigravity".into()),
                    options: agy_opts.clone(),
                    agents: vec![
                        AgentOffer {
                            id: "agy".into(),
                            name: "Antigravity".into(),
                            found: true,
                            signed_in: Some(true),
                            options: agy_opts,
                            ..AgentOffer::default()
                        },
                        AgentOffer {
                            id: "codex-acp".into(),
                            name: "Codex".into(),
                            found: true,
                            signed_in: Some(true),
                            options: codex_mac_opts,
                            ..AgentOffer::default()
                        },
                    ],
                    ..HostSettings::default()
                })));
                pc.hear_for_test(Update::Settings(Box::new(HostSettings {
                    taking: Some("Claude Code".into()),
                    options: claude_opts.clone(),
                    agents: vec![
                        AgentOffer {
                            id: "claude".into(),
                            name: "Claude Code".into(),
                            found: true,
                            signed_in: Some(true),
                            options: claude_opts,
                            ..AgentOffer::default()
                        },
                        AgentOffer {
                            id: "codex-acp".into(),
                            name: "Codex".into(),
                            found: true,
                            signed_in: Some(true),
                            options: codex_pc_opts,
                            ..AgentOffer::default()
                        },
                    ],
                    ..HostSettings::default()
                })));

                let mac_115 = make_project("m-115", "115Lab", Some("tacshi/115Lab"), Some("main"));
                let mac_115_go = make_project("m-115-go", "115Lab (go)", None, Some("main"));
                let pc_115 = make_project("p-115", "115Lab", Some("tacshi/115Lab"), Some("main"));

                mac.hear_for_test(Update::Projects(vec![mac_115.clone(), mac_115_go.clone()]));
                pc.hear_for_test(Update::Projects(vec![pc_115.clone()]));
                pc.work_in(&pc_115.id);

                let outcome = (|| -> Result<(), String> {
                    // 1. Multi-project selection on Mac (`115Lab` + `115Lab (go)`): PC lacks `115Lab (go)`,
                    //    so Claude Code on PC must NOT be offered and attempting to take it must not
                    //    drop `115Lab (go)` or switch to PC.
                    desk.start_in(&mac, &mac_115.id);
                    mac.toggle_project(&mac_115_go.id);
                    mac.choose_branching(Branching::Here);
                    let takers = untracked(|| agent_takers(desk));
                    if takers.iter().any(|t| t.key.as_str() == "claude") {
                        return Err("PC-only Claude must not be offered when PC lacks one of the chosen repos".into());
                    }
                    if take_agent(desk, &SharedString::from("claude")) {
                        return Err(
                            "take_agent must refuse a remote provider that cannot host every chosen repo".into()
                        );
                    }
                    if untracked(|| desk.current()) != mac {
                        return Err("refused remote provider must not switch hosts".into());
                    }
                    if untracked(|| mac.chosen_ids()) != vec![mac_115.id.clone(), mac_115_go.id.clone()] {
                        return Err("refused remote provider must keep all selected repos".into());
                    }
                    if untracked(|| mac.branching()) != Branching::Here {
                        return Err("branch selection must stay intact".into());
                    }

                    // 2. Changing model on Mac keeps both repos and the branch selection.
                    if !take_agent(desk, &SharedString::from("codex-acp")) {
                        return Err("selecting local Codex should succeed".into());
                    }
                    choose_agent_option(desk, &SharedString::from("model"), &SharedString::from("gpt-5.4"));
                    if untracked(|| mac.chosen_ids()) != vec![mac_115.id.clone(), mac_115_go.id.clone()] {
                        return Err("changing model on local host must keep both repos".into());
                    }
                    if untracked(|| mac.branching()) != Branching::Here {
                        return Err("changing model on local host must keep branch".into());
                    }

                    // 3. Changing branch never affects repo or model selection; background project
                    //    metadata refresh on the same repo must not clear `Branching::Existing`.
                    desk.start_in(&mac, &mac_115.id);
                    mac.choose_branching(Branching::Existing { branch: "feat-port".into() });
                    if untracked(|| mac.chosen_ids()) != vec![mac_115.id.clone()]
                        || untracked(|| mac.next_agent()).as_deref() != Some("codex-acp")
                    {
                        return Err("changing branch must not affect repo or agent".into());
                    }
                    let mac_115_refreshed = make_project("m-115", "115Lab", Some("tacshi/115Lab"), Some("dev"));
                    mac.hear_for_test(Update::Projects(vec![mac_115_refreshed, mac_115_go.clone()]));
                    if untracked(|| mac.branching()) != (Branching::Existing { branch: "feat-port".into() }) {
                        return Err("same-repo project refresh must not clear Existing branch choice".into());
                    }

                    // 4. Single shared git repo (`115Lab` on Mac & PC): switching to PC-only Claude
                    //    switches to PC's `115Lab` and preserves `Branching::Existing`.
                    if !take_agent(desk, &SharedString::from("claude")) {
                        return Err("Claude should be available when both hosts have 115Lab".into());
                    }
                    if untracked(|| desk.current()) != pc {
                        return Err("picking PC-only Claude on shared 115Lab should switch to PC".into());
                    }
                    if untracked(|| pc.chosen_ids()) != vec![pc_115.id.clone()] {
                        return Err("switching to PC for Claude must keep 115Lab selected".into());
                    }
                    if untracked(|| pc.branching()) != (Branching::Existing { branch: "feat-port".into() }) {
                        return Err("switching to PC for Claude must preserve branch selection".into());
                    }

                    // 5. Cloud repo selected on Mac while PC lacks ManagedRepos: changing model must
                    //    stay on Mac and never cancel the cloud repo.
                    let cloud = ForgeRemote {
                        kind: ForgeKind::GitHub,
                        host: "github.com".into(),
                        repo: "nsgo-dev/nsgo".into(),
                    };
                    desk.start_in_cloud_repo(&mac, cloud.clone());
                    if untracked(|| agent_takers(desk)).iter().any(|t| t.key.as_str() == "claude") {
                        return Err("PC without ManagedRepos must not be offered for a cloud repo".into());
                    }
                    if take_agent(desk, &SharedString::from("claude")) {
                        return Err("take_agent must not switch to a host that drops the cloud repo".into());
                    }
                    if untracked(|| desk.current()) != mac
                        || untracked(|| mac.chosen_cloud_repo()) != Some(cloud.clone())
                    {
                        return Err("cloud repo selection must stay intact after refused remote model".into());
                    }
                    if !take_agent(desk, &SharedString::from("codex-acp")) {
                        return Err("switching to local Codex on cloud repo should succeed".into());
                    }
                    if untracked(|| desk.current()) != mac || untracked(|| mac.chosen_cloud_repo()) != Some(cloud) {
                        return Err("changing local provider must keep cloud repo selection".into());
                    }

                    // 6. Selecting a repo on another computer carries compatible provider/model and
                    //    portable branch (`Here`), while clearing repo-specific `Existing` on a different repo.
                    desk.start_in(&pc, &pc_115.id);
                    if untracked(|| pc.next_agent()).as_deref() != Some("codex-acp") {
                        return Err("start_in(&pc) should preserve Mac's compatible Codex provider".into());
                    }
                    choose_agent_option(desk, &SharedString::from("effort"), &SharedString::from("high"));
                    pc.choose_branching(Branching::Here);
                    desk.start_in(&mac, &mac_115_go.id);
                    if untracked(|| desk.current()) != mac
                        || untracked(|| mac.chosen_ids()) != vec![mac_115_go.id.clone()]
                    {
                        return Err("start_in on Mac should select 115Lab (go)".into());
                    }
                    if untracked(|| mac.branching()) != Branching::Here {
                        return Err("portable branch (Here) must be preserved when switching repos across hosts".into());
                    }
                    if untracked(|| mac.next_agent()).as_deref() != Some("codex-acp") {
                        return Err(
                            "compatible agent (Codex) must be preserved when switching repos across hosts".into()
                        );
                    }
                    let carried = untracked(|| mac.preferred());
                    if !carried.iter().any(|c| c.id == "model" && c.value == "gpt-5.4") {
                        return Err(format!("compatible model (gpt-5.4) must carry across hosts, got {carried:?}"));
                    }
                    if !carried.iter().any(|c| c.id == "effort" && c.value == "high") {
                        return Err(format!("compatible effort (high) must carry across hosts, got {carried:?}"));
                    }

                    Ok(())
                })();

                let dir_to_clean = root.clone();
                cleanup(move || {
                    for host in untracked(|| desk.hosts()) {
                        host.end();
                    }
                    let _ = std::fs::remove_dir_all(&dir_to_clean);
                });

                *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
                view().w(px(40.0)).h(px(20.0)).test_id("composer-isolation-done").child(text("done"))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<ComposerIsolationBench>());
        cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:composer-isolation-done")?;
        drop(app);
        result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
    }
}
