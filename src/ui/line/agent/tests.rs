use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

fn pick(key: &str, name: &str) -> Pick {
    Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: SharedString::default() }
}

fn option(key: &str, name: &str, category: &str, choices: Vec<Pick>, chosen: &str) -> Choosable {
    Choosable {
        key: key.to_owned().into(),
        name: name.to_owned().into(),
        category: category.to_owned().into(),
        says: chosen.to_owned().into(),
        own: false,
        default_value: choices.first().map(|c| c.key.clone()).unwrap_or_default(),
        choices,
        chosen: chosen.to_owned().into(),
    }
}

fn taker(key: &str, name: &str, chosen: bool, models: Vec<Pick>) -> Taker {
    Taker {
        key: key.to_owned().into(),
        name: name.to_owned().into(),
        chosen,
        interrupts: false,
        host: None,
        quota: None,
        quota_note: SharedString::default(),
        model_option: "model".into(),
        models,
    }
}

#[test]
fn options_classify_by_category_and_fallback_name() {
    let model = option("model", "Model", "model", vec![pick("opus", "Opus")], "opus");
    let thought = option("thought_level", "Reasoning", "thought_level", vec![pick("high", "High")], "high");
    let effort_legacy = option("reasoning_effort", "Effort", "", vec![pick("max", "Max")], "max");
    let mode = option("mode", "Mode", "mode", vec![pick("auto", "Auto")], "auto");
    let speed = option("fast_mode", "Speed", "", vec![pick("std", "Standard"), pick("fast", "Fast")], "std");
    assert_eq!(classify(&model), OptionKind::Model);
    assert_eq!(classify(&thought), OptionKind::Reasoning);
    assert_eq!(classify(&effort_legacy), OptionKind::Reasoning);
    assert_eq!(classify(&mode), OptionKind::Mode);
    assert_eq!(classify(&speed), OptionKind::Extra);
}

#[test]
fn search_and_pinned_models_span_all_providers_while_provider_view_hides_redundant_icons() {
    let claude = taker(
        "claude-agent-acp",
        "Claude Code",
        true,
        vec![pick("opus", "Claude Opus 4.6"), pick("sonnet", "Claude Sonnet 4.6")],
    );
    let codex = taker("codex-acp", "Codex", false, vec![pick("gpt-5.4", "GPT-5.4"), pick("o3", "o3")]);
    let takers = [claude, codex];
    let options = [option(
        "model",
        "Model",
        "model",
        vec![pick("opus", "Claude Opus 4.6"), pick("sonnet", "Claude Sonnet 4.6")],
        "opus",
    )];
    let pins = [(SharedString::from("codex-acp"), SharedString::from("gpt-5.4"))];

    // Default single-provider view: only Claude's models, no redundant provider icons.
    let active = visible_models(&takers, &options, &pins, "", &Shelf::Chosen, "Claude Code");
    assert_eq!(active.len(), 2);
    assert!(active.iter().all(|m| !m.show_provider));
    assert!(active[0].active && !active[1].active);

    // Cross-provider search: finds Codex's GPT-5.4 while on Claude, with provider icon shown.
    let found = visible_models(&takers, &options, &pins, "gpt", &Shelf::Chosen, "Claude Code");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].agent_key.as_str(), "codex-acp");
    assert!(found[0].show_provider && found[0].pinned);

    // Pinned tab: lists pinned models across providers with provider icons.
    let starred = visible_models(&takers, &options, &pins, "", &Shelf::Pinned, "Claude Code");
    assert_eq!(starred.len(), 1);
    assert_eq!(starred[0].model_key.as_str(), "gpt-5.4");
    assert!(starred[0].show_provider && starred[0].pinned);

    // Looking at Codex from Claude: its models, none of them the one in use.
    let looked = visible_models(&takers, &options, &pins, "", &Shelf::Agent("codex-acp".into()), "Claude Code");
    assert_eq!(looked.iter().map(|m| m.model_key.as_str()).collect::<Vec<_>>(), ["gpt-5.4", "o3"]);
    assert!(looked.iter().all(|m| !m.active && m.agent_key.as_str() == "codex-acp"));
}

#[test]
fn the_system_menu_offers_the_agents_then_each_setting_as_one_choice_and_says_which_was_picked() {
    let takers = ["Claude", "Codex"].map(|name| taker(&name.to_lowercase(), name, name == "Codex", Vec::new()));
    let mode = option("mode", "Mode", "mode", vec![pick("auto", "Auto"), pick("plan", "Plan")], "auto");
    let items = agent_items(&takers, "For the next session", std::slice::from_ref(&mode));
    let [agents, settings] = items.as_slice() else { panic!("two sections: {items:?}") };
    assert!(agents.inline && agents.single_selection);
    assert_eq!(agents.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(false), Some(true)]);
    assert_eq!(settings.label, "For the next session");
    let [modes] = settings.items.as_slice() else { panic!("one setting") };
    assert!(!modes.inline && modes.single_selection);
    assert_eq!(modes.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(true), Some(false)]);
    assert_eq!(picked(&agents.items[0].id), Some(Picked::Agent("claude".into())));
    assert_eq!(picked(&modes.items[1].id), Some(Picked::Choice("mode".into(), "plan".into())));
    assert_eq!(picked("nothing"), None);
}

#[test]
fn the_system_menu_folds_the_chosen_agents_models_into_its_submenu_without_duplicating_model() {
    let takers = [
        Taker {
            quota_note: "88% left".into(),
            ..taker("agy", "Antigravity", true, vec![pick("neon", "Gemini Neon"), pick("carbon", "Gemini Carbon")])
        },
        Taker { quota_note: "94% left".into(), ..taker("codex", "Codex", false, vec![pick("o3", "o3")]) },
        taker("quill", "Quill", false, Vec::new()),
    ];
    let model = Choosable {
        says: "Gemini Neon".into(),
        ..option("model", "Model", "model", vec![pick("neon", "Gemini Neon"), pick("carbon", "Gemini Carbon")], "neon")
    };
    let effort = option("thought_level", "Thinking Level", "thought_level", vec![pick("xhigh", "Extra High")], "xhigh");
    let mode = option("mode", "Mode", "mode", vec![pick("auto", "Auto")], "auto");

    let items = agent_items(&takers, "For this session", &[model.clone(), effort, mode]);
    let [agents, settings] = items.as_slice() else { panic!("two sections: {items:?}") };
    assert!(agents.inline && !agents.single_selection, "mixed submenu section is not single_selection");
    let [agy, codex, quill] = agents.items.as_slice() else { panic!("three agents: {items:?}") };

    assert!(agy.single_selection && !agy.inline);
    assert_eq!(agy.checked, Some(true), "active agent submenu stays checked for screen readers");
    assert_eq!(agy.icon.as_deref(), Some("checkmark"));
    assert!(agy.svg.as_deref().is_some_and(|s| s.starts_with("<svg ")));
    assert_eq!(agy.subtitle.as_deref(), Some("Gemini Neon \u{00b7} 88% left"));
    assert_eq!(agy.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(true), Some(false)]);
    assert_eq!(
        picked(&agy.items[1].id),
        Some(Picked::Choice("model".into(), "carbon".into())),
        "picking another model of the active agent uses Picked::Choice without switching agents"
    );

    assert_eq!((codex.label.as_str(), codex.subtitle.as_deref()), ("Codex", Some("94% left")));
    assert_eq!(codex.checked, None);
    assert_eq!(codex.icon, None);
    let [o3] = codex.items.as_slice() else { panic!("one model: {codex:?}") };
    assert_eq!(o3.label, "o3");
    let picked_codex = Picked::Model { agent: "codex".into(), option: "model".into(), model: "o3".into() };
    assert_eq!(picked(&o3.id), Some(picked_codex));

    assert_eq!(quill.checked, None, "leaf agent beside submenus is not rendered as a checkbox");
    assert_eq!(picked(&quill.id), Some(Picked::Agent("quill".into())), "one with no models listed is taken as it is");

    assert_eq!(settings.items.len(), 2, "Model is folded into Antigravity and not duplicated below");
    assert_eq!(
        settings.items.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(),
        [said("Thinking Level").as_str(), said("Mode").as_str()]
    );

    // A second model-category option with a distinct key is NOT hidden when the first is folded.
    let fast_model = option("fast_model", "Fast Model", "model", vec![pick("flash", "Gemini Flash")], "flash");
    let with_second_model = agent_items(&takers, "For this session", &[model.clone(), fast_model]);
    assert_eq!(with_second_model.len(), 2);
    assert_eq!(with_second_model[1].items.len(), 1);
    assert_eq!(with_second_model[1].items[0].label, "Fast Model");

    // When Model is the only option and gets folded, no empty settings section is emitted.
    let only_model = agent_items(&takers, "For this session", std::slice::from_ref(&model));
    assert_eq!(only_model.len(), 1);

    // If options are not loaded yet, the chosen agent still exposes its cached models as a submenu.
    let cached_only = agent_items(&takers, "", &[]);
    let [agy_cached, ..] = cached_only[0].items.as_slice() else { panic!("three agents: {cached_only:?}") };
    assert_eq!(agy_cached.checked, Some(true));
    assert_eq!(agy_cached.subtitle.as_deref(), Some("88% left"));
    assert_eq!(agy_cached.icon.as_deref(), Some("checkmark"));
    assert_eq!(picked(&agy_cached.items[0].id), Some(Picked::Choice("model".into(), "neon".into())));

    // If no taker matches the active agent, Model is kept in settings rather than dropped.
    let none_chosen = takers.iter().cloned().map(|t| Taker { chosen: false, ..t }).collect::<Vec<_>>();
    let kept = agent_items(&none_chosen, "For this session", std::slice::from_ref(&model));
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1].items[0].label, said("Model"));
}

#[test]
fn the_system_menu_says_when_another_agent_stops_the_turn() {
    let mut takers = ["Claude", "Codex"].map(|name| taker(&name.to_lowercase(), name, name == "Codex", Vec::new()));
    assert_eq!(agent_items(&takers, "", &[])[0].label, tr("app.line_agent.which_agent").as_str());
    takers[0].interrupts = true;
    assert_eq!(agent_items(&takers, "", &[])[0].label, tr(INTERRUPTS).as_str());
}

#[test]
fn the_picker_warns_of_stopping_the_turn_only_where_another_agent_can_be_taken() {
    let claude = taker("claude", "Claude", true, vec![pick("opus", "Opus")]);
    let mut codex = taker("codex", "Codex", false, vec![pick("o3", "o3")]);
    codex.interrupts = true;
    let options = [option("model", "Model", "model", vec![pick("opus", "Opus")], "opus")];
    let warns = |codex: &Taker, query: &str, shelf: Shelf| {
        let takers = [claude.clone(), codex.clone()];
        may_interrupt(&takers, &visible_models(&takers, &options, &[], query, &shelf, "Claude"))
    };
    assert!(!warns(&codex, "", Shelf::Chosen), "another model of the same agent does not stop the turn");
    assert!(warns(&codex, "", Shelf::Agent("codex".into())));
    assert!(warns(&codex, "o3", Shelf::Chosen));
    codex.models.clear();
    assert!(warns(&codex, "", Shelf::Chosen), "an agent with no models listed is taken as it is pressed");
    codex.interrupts = false;
    assert!(!warns(&codex, "", Shelf::Chosen));
}

#[test]
fn one_agent_is_not_offered_and_keeps_model_among_its_settings() {
    let only = [taker("claude", "Claude", true, Vec::new())];
    assert!(agent_items(&only, "For this session", &[]).is_empty());

    let model = option("model", "Model", "model", vec![pick("opus", "Opus"), pick("sonnet", "Sonnet")], "opus");
    let items = agent_items(&only, "For this session", std::slice::from_ref(&model));
    let [settings] = items.as_slice() else { panic!("one settings section: {items:?}") };
    let [models] = settings.items.as_slice() else { panic!("model kept when only one agent: {settings:?}") };
    assert_eq!(models.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(true), Some(false)]);
    assert_eq!(picked(&models.items[1].id), Some(Picked::Choice("model".into(), "sonnet".into())));
}

#[component]
fn PickerBench() -> impl IntoElement {
    let current_agent = signal(SharedString::from("claude-agent-acp"));
    let claude_model = signal(SharedString::from("opus"));
    let claude_effort = signal(SharedString::from("extra_high"));
    let claude_mode = signal(SharedString::from("auto"));
    let claude_speed = signal(SharedString::from("standard"));
    let codex_model = signal(SharedString::from("gpt-5.4"));
    let codex_mode = signal(SharedString::from("auto"));
    let pins = signal(Vec::<(SharedString, SharedString)>::new());

    let claude_models = vec![
        Pick { key: "opus".into(), name: "Claude Opus 4.6".into(), about: "Deepest reasoning".into() },
        Pick { key: "sonnet".into(), name: "Claude Sonnet 4.6".into(), about: "Fast everyday coding".into() },
        Pick { key: "haiku".into(), name: "Claude Haiku 4.5".into(), about: "Quick edits".into() },
    ];
    let codex_models = vec![
        Pick { key: "gpt-5.4".into(), name: "GPT-5.4".into(), about: "Flagship coding".into() },
        Pick { key: "o3".into(), name: "o3".into(), about: "Hard reasoning".into() },
    ];
    let takers = {
        let claude_models = claude_models.clone();
        let codex_models = codex_models.clone();
        move || {
            let active = current_agent.get();
            vec![
                Taker {
                    key: "claude-agent-acp".into(),
                    name: "Claude Code".into(),
                    chosen: active.as_str() == "claude-agent-acp",
                    interrupts: false,
                    host: None,
                    quota: None,
                    quota_note: "94% left".into(),
                    model_option: "model".into(),
                    models: claude_models.clone(),
                },
                Taker {
                    key: "codex-acp".into(),
                    name: "Codex".into(),
                    chosen: active.as_str() == "codex-acp",
                    interrupts: false,
                    host: None,
                    quota: None,
                    quota_note: SharedString::default(),
                    model_option: "model".into(),
                    models: codex_models.clone(),
                },
            ]
        }
    };
    let options = move || {
        if current_agent.get().as_str() == "claude-agent-acp" {
            let m = claude_model.get();
            let e = claude_effort.get();
            let md = claude_mode.get();
            let sp = claude_speed.get();
            let name_of = |list: &[Pick], key: &str| {
                list.iter().find(|p| p.key.as_str() == key).map(|p| p.name.clone()).unwrap_or_default()
            };
            let efforts = vec![
                pick("low", "Low"),
                pick("medium", "Medium"),
                pick("high", "High"),
                pick("extra_high", "Extra High"),
                pick("max", "Max"),
            ];
            let modes = vec![pick("ask", "Ask"), pick("plan", "Plan"), pick("auto", "Auto")];
            let speeds = vec![pick("standard", "Standard"), pick("fast", "Fast")];
            vec![
                Choosable {
                    key: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    says: name_of(&claude_models, &m),
                    own: true,
                    default_value: "sonnet".into(),
                    choices: claude_models.clone(),
                    chosen: m,
                },
                Choosable {
                    key: "thought_level".into(),
                    name: "Reasoning".into(),
                    category: "thought_level".into(),
                    says: name_of(&efforts, &e),
                    own: true,
                    default_value: "medium".into(),
                    choices: efforts,
                    chosen: e,
                },
                Choosable {
                    key: "mode".into(),
                    name: "Mode".into(),
                    category: "mode".into(),
                    says: name_of(&modes, &md),
                    own: true,
                    default_value: "auto".into(),
                    choices: modes,
                    chosen: md,
                },
                Choosable {
                    key: "speed".into(),
                    name: "Speed".into(),
                    category: "".into(),
                    says: name_of(&speeds, &sp),
                    own: false,
                    default_value: "standard".into(),
                    choices: speeds,
                    chosen: sp,
                },
            ]
        } else {
            let m = codex_model.get();
            let md = codex_mode.get();
            let modes = vec![pick("read", "Read only"), pick("auto", "Auto"), pick("full", "Full")];
            let model_name = codex_models.iter().find(|p| p.key == m).map(|p| p.name.clone()).unwrap_or_default();
            let mode_name = modes.iter().find(|p| p.key == md).map(|p| p.name.clone()).unwrap_or_default();
            vec![
                Choosable {
                    key: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    says: model_name,
                    own: true,
                    default_value: "gpt-5.4".into(),
                    choices: codex_models.clone(),
                    chosen: m,
                },
                Choosable {
                    key: "mode".into(),
                    name: "Mode".into(),
                    category: "mode".into(),
                    says: mode_name,
                    own: true,
                    default_value: "auto".into(),
                    choices: modes,
                    chosen: md,
                },
            ]
        }
    };
    let on_take = move |key: &SharedString| current_agent.set(key.clone());
    let on_choose = move |opt: &SharedString, val: &SharedString| {
        if current_agent.get_untracked().as_str() == "claude-agent-acp" {
            match opt.as_str() {
                "model" => claude_model.set(val.clone()),
                "thought_level" => claude_effort.set(val.clone()),
                "mode" => claude_mode.set(val.clone()),
                "speed" => claude_speed.set(val.clone()),
                _ => {}
            }
        } else {
            match opt.as_str() {
                "model" => codex_model.set(val.clone()),
                "mode" => codex_mode.set(val.clone()),
                _ => {}
            }
        }
    };
    let on_pick_model = move |agent_key: &SharedString, opt: &SharedString, val: &SharedString| {
        current_agent.set(agent_key.clone());
        on_choose(opt, val);
    };
    let on_pin = move |a: &SharedString, m: &SharedString| {
        pins.update(|list| {
            let entry = (a.clone(), m.clone());
            if let Some(at) = list.iter().position(|x| *x == entry) {
                list.remove(at);
            } else {
                list.push(entry);
            }
        });
    };
    let takers_stored = stored(takers);
    let options_stored = stored(options);
    let content = move || {
        view().flex_1().items_start().justify_end().p_6().bg(crate::ui::paint::BACKGROUND).child(
            AgentMenu {
                takers: move || takers_stored.with(|f| f()),
                on_take,
                title: || SharedString::from("For this session"),
                options: move || options_stored.with(|f| f()),
                on_open: || {},
                on_choose,
                on_pick_model,
                pinned: move || pins.get(),
                on_pin,
            }
            .build(move || {
                if current_agent.get().as_str() == "claude-agent-acp" {
                    SharedString::from("Claude Code")
                } else {
                    SharedString::from("Codex")
                }
            }),
        )
    };
    nsh_core::element::desktop::window().id("main").open(true).content(content)
}

#[test]
fn multi_pane_picker_switches_providers_reasoning_mode_search_and_pins() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    let mut config = EngineConfig::new(Root::of::<PickerBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(900.0), height: px(640.0) };
    let mut app = Headless::start(config).unwrap();

    // Trigger chip shows agent, model, and effort level.
    app.wait_for("label:Agent: Claude Code \u{00b7} Claude Opus 4.6 \u{00b7} Extra High").unwrap();
    app.wait_for("label:/^Agent: Claude Code/").unwrap();
    app.press("label:/^Agent: Claude Code/").unwrap();
    app.wait_for("id:agent-picker").unwrap();

    // Provider rail, models, slim effort slider, Mode segmented bar, and Speed segmented bar, all flat.
    app.wait_for("label:Claude Opus 4.6, chosen").unwrap();
    app.wait_for("label:Reasoning: Extra High").unwrap();
    app.wait_for("id:effort-readout >> text:/^Extra High$/").unwrap();
    assert_eq!(app.screen().count("text:/94% left/").unwrap(), 0, "provider rail does not repeat quota");
    app.wait_for("label:Mode: Auto").unwrap();
    app.wait_for("label:Speed: Standard").unwrap();
    // An extra setting says its own name beside its choices; the mode has its shield instead.
    app.wait_for("text:/^Speed$/").unwrap();
    assert_eq!(app.screen().count("text:/^Mode$/").unwrap(), 0, "the mode is not named twice");

    // 1-click reset to default effort, plus mode and speed updates without drill-down.
    app.press("label:Use default").unwrap();
    app.wait_for("label:Reasoning: Medium").unwrap();
    app.wait_for("id:effort-readout >> text:/^Medium$/").unwrap();
    app.wait_for("id:effort-readout >> text:/^Default$/").unwrap();
    app.wait_for("label:Agent: Claude Code \u{00b7} Claude Opus 4.6 \u{00b7} Medium").unwrap();
    app.press("label:Plan").unwrap();
    app.wait_for("label:Mode: Plan").unwrap();
    app.press("label:Fast").unwrap();
    app.wait_for("label:Speed: Fast").unwrap();

    // Pin a Claude model, then look at Codex: nothing changes until one of its models is picked.
    assert_eq!(app.screen().count("label:Pinned models").unwrap(), 0);
    app.press("label:Pin Claude Sonnet 4.6").unwrap();
    app.wait_for("label:Unpin Claude Sonnet 4.6").unwrap();
    app.press("label:Codex").unwrap();
    app.wait_for("label:GPT-5.4").unwrap();
    app.wait_for("label:Claude Code, chosen").unwrap();
    app.wait_for("label:/^Agent: Claude Code/").unwrap();
    let tall = |app: &Headless| app.screen().layout("id:agent-picker").unwrap().unwrap().bounds.size.height.0;
    let with_effort = tall(&app);
    app.press("label:GPT-5.4").unwrap();
    app.wait_for("label:Codex, chosen").unwrap();
    app.wait_for("label:GPT-5.4, chosen").unwrap();
    assert_eq!(app.screen().count("id:effort-readout").unwrap(), 0, "Codex has no effort to slide");
    assert_eq!(tall(&app), with_effort, "the picker keeps its size for a model without effort");
    assert_eq!(app.screen().count("text:/has no effort setting/").unwrap(), 0);

    // Cross-provider search finds Claude Haiku while on Codex and switches both provider + model in 1 click.
    app.type_text("id:model-search", "haiku").unwrap();
    app.wait_for("label:Claude Haiku 4.5, Claude Code").unwrap();
    app.press("label:Claude Haiku 4.5, Claude Code").unwrap();
    app.wait_for("label:/^Agent: Claude Code \u{00b7} Claude Haiku 4.5/").unwrap();

    // Pinned tab shows pinned Sonnet across providers.
    app.press("label:Clear search").unwrap();
    app.press("label:Pinned models").unwrap();
    app.wait_for("label:Claude Sonnet 4.6, Claude Code").unwrap();
    app.press("label:Claude Sonnet 4.6, Claude Code").unwrap();
    app.wait_for("label:/^Agent: Claude Code \u{00b7} Claude Sonnet 4.6/").unwrap();

    // Switch away from Pinned, close and reopen: with saves present it defaults back to Pinned.
    app.press("label:Codex").unwrap();
    app.press("label:GPT-5.4").unwrap();
    app.wait_for("label:GPT-5.4, chosen").unwrap();
    app.press("label:/^Agent: Codex/").unwrap();
    app.wait_for_gone("id:agent-picker", std::time::Duration::from_secs(2)).unwrap();
    app.press("label:/^Agent: Codex/").unwrap();
    app.wait_for("id:agent-picker").unwrap();
    app.wait_for("label:Claude Sonnet 4.6, Claude Code").unwrap();
    app.press("label:Unpin Claude Sonnet 4.6").unwrap();
    app.wait_for("label:GPT-5.4, chosen").unwrap();
    assert_eq!(app.screen().count("label:Pinned models").unwrap(), 0);
}

#[test]
fn compact_window_keeps_the_picker_inside_the_screen() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    let mut config = EngineConfig::new(Root::of::<PickerBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(390.0), height: px(640.0) };
    let mut app = Headless::start(config).unwrap();

    app.wait_for("label:/^Agent: Claude Code/").unwrap();
    app.press("label:/^Agent: Claude Code/").unwrap();
    app.wait_for("id:agent-picker").unwrap();
    app.wait_for("label:Claude Opus 4.6, chosen").unwrap();
    app.wait_for("label:Reasoning: Extra High").unwrap();
    let picker = app.screen().layout("id:agent-picker").unwrap().unwrap().bounds;
    assert!(picker.size.width.0 <= 390.0, "compact picker stays inside 390pt viewport: {picker:?}");
}

#[test]
fn left_rail_shows_remote_host_sits_beside_models_and_keeps_effort_row_slim() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn RailGeometryBench() -> impl IntoElement {
        let models = vec![pick("opus", "Claude Opus 4.6"), pick("sonnet", "Claude Sonnet 4.6")];
        let takers = {
            let models = models.clone();
            move || {
                vec![
                    Taker {
                        key: "agy".into(),
                        name: "Antigravity".into(),
                        chosen: true,
                        interrupts: false,
                        host: None,
                        quota: None,
                        quota_note: "99% left".into(),
                        model_option: "model".into(),
                        models: vec![pick("neon", "Gemini Neon")],
                    },
                    Taker {
                        key: "claude".into(),
                        name: "Claude Code".into(),
                        chosen: false,
                        interrupts: false,
                        host: Some("ROCKYPC".into()),
                        quota: None,
                        quota_note: "ROCKYPC \u{00b7} 94% left".into(),
                        model_option: "model".into(),
                        models: models.clone(),
                    },
                ]
            }
        };
        let options = || {
            let efforts = vec![pick("low", "Low"), pick("medium", "Medium"), pick("high", "High")];
            vec![
                Choosable {
                    key: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    says: "Gemini Neon".into(),
                    own: true,
                    default_value: "neon".into(),
                    choices: vec![pick("neon", "Gemini Neon")],
                    chosen: "neon".into(),
                },
                Choosable {
                    key: "effort".into(),
                    name: "Effort".into(),
                    category: "effort".into(),
                    says: "High".into(),
                    own: false,
                    default_value: "high".into(),
                    choices: efforts,
                    chosen: "high".into(),
                },
            ]
        };
        let takers = stored(takers);
        let content = move || {
            view().flex_1().items_start().justify_end().p_6().bg(crate::ui::paint::BACKGROUND).child(
                AgentMenu {
                    takers: move || takers.with(|f| f()),
                    on_take: |_: &SharedString| {},
                    title: || SharedString::from("For the next session"),
                    options,
                    on_open: || {},
                    on_choose: |_: &SharedString, _: &SharedString| {},
                    on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
                    pinned: Vec::new,
                    on_pin: |_: &SharedString, _: &SharedString| {},
                }
                .build(|| SharedString::from("Antigravity")),
            )
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    let mut config = EngineConfig::new(Root::of::<RailGeometryBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(900.0), height: px(640.0) };
    let mut app = Headless::start(config).unwrap();

    app.wait_for("label:/^Agent: Antigravity/").unwrap();
    app.press("label:/^Agent: Antigravity/").unwrap();
    app.wait_for("id:agent-picker").unwrap();
    app.wait_for("label:Claude Code, ROCKYPC").unwrap();
    app.wait_for("text:/^ROCKYPC$/").unwrap();
    assert_eq!(app.screen().count("text:/99% left|94% left/").unwrap(), 0, "quota is omitted from provider rail");

    let rail_item = app.screen().layout("label:Claude Code, ROCKYPC").unwrap().unwrap().bounds;
    let model_item = app.screen().layout("label:Gemini Neon, chosen").unwrap().unwrap().bounds;
    assert!(
        rail_item.origin.x.0 + rail_item.size.width.0 <= model_item.origin.x.0 + 1.0,
        "provider rail sits to the left of the model list: rail={rail_item:?} model={model_item:?}"
    );

    let effort_readout = app.screen().layout("id:effort-readout").unwrap().unwrap().bounds;
    assert!(effort_readout.size.height.0 <= 24.0, "slim effort readout stays single-line: {effort_readout:?}");
    app.wait_for("id:effort-readout >> text:/^High$/").unwrap();
    app.wait_for("id:effort-readout >> text:/^Default$/").unwrap();
}

#[test]
fn model_row_tip_detail_combines_provider_and_about_cleanly() {
    let base = ModelEntry {
        id: "a".into(),
        agent_key: "opencode".into(),
        agent_name: "OpenCode".into(),
        option_key: "model".into(),
        model_key: "deep-research".into(),
        name: "Google / Deep Research Max Preview (Apr-2026)".into(),
        about: SharedString::default(),
        active: false,
        is_default: false,
        pinned: false,
        show_provider: false,
    };
    assert_eq!(model_row_tip_detail(&base), "");

    let with_about = ModelEntry { about: "Deep research mode".into(), ..base.clone() };
    assert_eq!(model_row_tip_detail(&with_about), "Deep research mode");

    let with_provider = ModelEntry { show_provider: true, ..base.clone() };
    assert_eq!(model_row_tip_detail(&with_provider), "OpenCode");

    let with_both = ModelEntry { show_provider: true, about: "Deep research mode".into(), ..base };
    assert_eq!(model_row_tip_detail(&with_both), "OpenCode \u{00b7} Deep research mode");
}

#[component]
fn LongModelPickerBench() -> impl IntoElement {
    let chosen_model = signal(SharedString::from("deepseek-v41"));
    let chosen_effort = signal(SharedString::from("high"));
    let models = vec![
        Pick {
            key: "deepseek-v41".into(),
            name: "OpenCode Go / DeepSeek V4.1 Flash 1214".into(),
            about: SharedString::default(),
        },
        Pick {
            key: "deep-research-max".into(),
            name: "Google / Deep Research Max Preview (Apr-2026)".into(),
            about: "Long-horizon web and code research".into(),
        },
    ];
    let options = {
        let models = models.clone();
        move || {
            let m = chosen_model.get();
            let e = chosen_effort.get();
            let efforts = vec![pick("low", "Low"), pick("high", "High"), pick("max", "Max")];
            let model_name = models.iter().find(|p| p.key == m).map(|p| p.name.clone()).unwrap_or_default();
            let effort_name = efforts.iter().find(|p| p.key == e).map(|p| p.name.clone()).unwrap_or_default();
            vec![
                Choosable {
                    key: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    says: model_name,
                    own: true,
                    default_value: "deepseek-v41".into(),
                    choices: models.clone(),
                    chosen: m,
                },
                Choosable {
                    key: "effort".into(),
                    name: "Effort".into(),
                    category: "effort".into(),
                    says: effort_name,
                    own: true,
                    default_value: "high".into(),
                    choices: efforts,
                    chosen: e,
                },
            ]
        }
    };
    let options_stored = stored(options);
    let content = move || {
        view().flex_1().items_start().justify_end().p_6().bg(crate::ui::paint::BACKGROUND).child(
            AgentMenu {
                takers: Vec::new,
                on_take: |_: &SharedString| {},
                title: || SharedString::from("For this session"),
                options: move || options_stored.with(|f| f()),
                on_open: || {},
                on_choose: move |opt: &SharedString, val: &SharedString| match opt.as_str() {
                    "model" => chosen_model.set(val.clone()),
                    "effort" => chosen_effort.set(val.clone()),
                    _ => {}
                },
                on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
                pinned: Vec::new,
                on_pin: |_: &SharedString, _: &SharedString| {},
            }
            .build(|| SharedString::from("OpenCode")),
        )
    };
    nsh_core::element::desktop::window().id("main").open(true).content(content)
}

#[test]
fn hover_tooltips_reveal_full_model_names_on_chip_and_rows() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    let mut config = EngineConfig::new(Root::of::<LongModelPickerBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(900.0), height: px(640.0) };
    let mut app = Headless::start(config).unwrap();

    let trigger_sel = "label:/^Agent: OpenCode/";
    app.wait_for(trigger_sel).unwrap();

    // 1. Hovering the composer trigger chip while closed shows the full model + agent/effort tooltip.
    app.hover(trigger_sel).unwrap();
    app.wait_for("id:agent-chip-tooltip >> text:/^OpenCode Go \\/ DeepSeek V4\\.1 Flash 1214$/").unwrap();
    app.wait_for("id:agent-chip-tooltip >> text:/^OpenCode \u{00b7} High$/").unwrap();

    // 2. Opening the model picker suppresses the trigger chip tooltip so it never overlaps the popover.
    app.press(trigger_sel).unwrap();
    app.wait_for("id:agent-picker").unwrap();
    app.wait_for_gone("id:agent-chip-tooltip", std::time::Duration::from_secs(2)).unwrap();

    // 3. Hovering a model row shows a tooltip with the full model name and optional description.
    let row_sel = "id:agent-picker >> label:Google / Deep Research Max Preview (Apr-2026)";
    app.wait_for(row_sel).unwrap();
    app.hover(row_sel).unwrap();
    app.wait_for("id:model-row-tooltip >> text:/^Google \\/ Deep Research Max Preview \\(Apr-2026\\)$/").unwrap();
    app.wait_for("id:model-row-tooltip >> text:/^Long-horizon web and code research$/").unwrap();
}

/// How many times [`ManyModelsBench`] was asked for its agents, and for its settings.
static ASKED: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

#[component]
fn ManyModelsBench() -> impl IntoElement {
    let model = signal(SharedString::from("m0"));
    let mode = signal(SharedString::from("auto"));
    let models = stored((0..300).map(|n| pick(&format!("m{n}"), &format!("Model {n}"))).collect::<Vec<_>>());
    let takers = move || {
        ASKED[0].fetch_add(1, Ordering::Relaxed);
        // What is left of an agent's quota is of the model in use.
        let open = Taker { quota_note: model.get(), ..taker("opencode", "OpenCode", true, models.get()) };
        vec![open, taker("codex-acp", "Codex", false, vec![pick("gpt-5.4", "GPT-5.4")])]
    };
    let options = move || {
        ASKED[1].fetch_add(1, Ordering::Relaxed);
        let modes = vec![pick("ask", "Ask"), pick("plan", "Plan"), pick("auto", "Auto")];
        vec![
            option("model", "Model", "model", models.get(), &model.get()),
            option("mode", "Mode", "mode", modes, &mode.get()),
        ]
    };
    let content = move || {
        view().flex_1().items_start().justify_end().p_6().child(
            AgentMenu {
                takers,
                on_take: |_: &SharedString| {},
                title: || SharedString::from("For this session"),
                options,
                on_open: || {},
                on_choose: move |option: &SharedString, value: &SharedString| match option.as_str() {
                    "model" => model.set(value.clone()),
                    _ => mode.set(value.clone()),
                },
                on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
                pinned: Vec::new,
                on_pin: |_: &SharedString, _: &SharedString| {},
            }
            .build(|| SharedString::from("OpenCode")),
        )
    };
    nsh_core::element::desktop::window().id("main").open(true).content(content)
}

#[test]
fn a_long_list_shows_whole_and_a_pick_asks_for_agents_and_settings_once() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    let mut config = EngineConfig::new(Root::of::<ManyModelsBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(900.0), height: px(640.0) };
    let mut app = Headless::start(config).unwrap();
    let asked = || ASKED.each_ref().map(|times| times.load(Ordering::Relaxed));

    app.wait_for("label:/^Agent: OpenCode/").unwrap();
    assert_eq!(asked(), [0, 1], "a closed menu needs the settings its chip shows, not the agents");
    app.press("label:/^Agent: OpenCode/").unwrap();
    app.wait_for("label:Model 0, chosen").unwrap();
    app.wait_for("label:Model 299").unwrap();
    assert_eq!(asked(), [1, 1]);

    app.press("label:Model 2").unwrap();
    app.wait_for("label:Model 2, chosen").unwrap();
    app.wait_for("label:Model 299").unwrap();
    assert_eq!(asked(), [2, 2]);

    app.press("label:Plan").unwrap();
    app.wait_for("label:Mode: Plan").unwrap();
    assert_eq!(asked(), [2, 3]);

    app.type_text("id:model-search", "model 29").unwrap();
    app.wait_for_gone("label:Model 2, chosen", std::time::Duration::from_secs(2)).unwrap();
    app.wait_for("label:Model 299, OpenCode").unwrap();
    assert_eq!(asked(), [2, 3], "searching asks for nothing again");
}
