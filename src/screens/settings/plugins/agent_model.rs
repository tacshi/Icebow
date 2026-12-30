//! Cascading Agent → Model → Effort picker for `PluginConfigKind::AgentModel` fields in
//! `Settings → Plugins`, mirroring the schedule form's option picker and fleet host scoping.

use std::path::PathBuf;

use icebow_proto::{AgentOffer, OptionKind, PluginAgentModel};
use nsh_core::prelude::*;
use serde_json::Value;

use super::fleet::{MergedPlugin, agents_host_for_plugin, host_by_home};
use crate::{
    desk::Desk,
    i18n::{Tr, said, tr},
    ui::{Pick, PickStyle, compact, pick, setting},
};

/// Builds the Agent picker choices: `"The usual one"` followed by enabled agents on the owning
/// host, plus a fallback entry if a saved agent ID is not currently present on this host.
pub(super) fn agent_picks(offers: &[AgentOffer], saved_agent: &str) -> Vec<Pick> {
    let mut out = Vec::with_capacity(offers.len() + 2);
    out.push(Pick {
        key: SharedString::default(),
        name: tr("settings.schedules.usual_agent"),
        about: SharedString::default(),
    });
    for offer in offers {
        out.push(Pick { key: offer.id.clone().into(), name: said(offer.called()), about: SharedString::default() });
    }
    let saved = saved_agent.trim();
    if !saved.is_empty() && !offers.iter().any(|o| o.id == saved) {
        out.push(Pick { key: saved.to_owned().into(), name: said(saved), about: SharedString::default() });
    }
    out
}

/// Builds the Model or Effort picker choices for `agent_id`, returning `None` when the agent does
/// not advertise that option and no saved override is present.
pub(super) fn option_picks(
    offers: &[AgentOffer],
    agent_id: &str,
    kind: OptionKind,
    saved_value: &str,
) -> Option<Vec<Pick>> {
    let saved = saved_value.trim();
    let opt = offers
        .iter()
        .find(|o| o.id == agent_id)
        .and_then(|agent| agent.options.iter().find(|o| o.kind() == Some(kind) && !o.choices.is_empty()));
    if opt.is_none() && saved.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    out.push(Pick {
        key: SharedString::default(),
        name: tr("settings.schedules.default_option"),
        about: SharedString::default(),
    });
    let mut has_saved = saved.is_empty();
    if let Some(opt) = opt {
        for choice in &opt.choices {
            if choice.value == saved {
                has_saved = true;
            }
            out.push(Pick {
                key: choice.value.clone().into(),
                name: said(opt.choice_display_name(choice)),
                about: said(&choice.about),
            });
        }
    }
    if !has_saved {
        out.push(Pick { key: saved.to_owned().into(), name: said(saved), about: SharedString::default() });
    }
    Some(out)
}

/// Updates the selected agent, resetting model and effort whenever the agent changes.
pub(super) fn with_agent_changed(current: &PluginAgentModel, next_agent: &str) -> PluginAgentModel {
    let next = next_agent.trim();
    if current.agent == next {
        return current.clone().normalized();
    }
    PluginAgentModel { agent: next.to_owned(), model: String::new(), effort: String::new() }.normalized()
}

/// Updates the selected model or effort on an already chosen agent.
pub(super) fn with_option_changed(current: &PluginAgentModel, kind: OptionKind, next_value: &str) -> PluginAgentModel {
    let mut next = current.clone();
    match kind {
        OptionKind::Model => next.model = next_value.trim().to_owned(),
        OptionKind::Effort => next.effort = next_value.trim().to_owned(),
    }
    next.normalized()
}

/// Renders a cascading Agent → Model → Effort picker field bound to a plugin's owning host
/// (or a specific host when `per_computer_home` is set on a `per_computer` field).
pub(super) fn plugin_agent_model_field(
    desk: Desk,
    item: ReadSignal<MergedPlugin>,
    per_computer_home: Option<PathBuf>,
    lbl_reactive: impl Fn() -> SharedString + Copy + 'static,
    about_reactive: impl Fn() -> SharedString + Copy + 'static,
    cur_val: impl Fn() -> Value + Copy + 'static,
    send_cfg: impl Fn(Value) + Copy + 'static,
) -> AnyElement {
    let home_stored = stored(per_computer_home);
    let agents_provider = move || {
        let host = match home_stored.get() {
            Some(home) => host_by_home(desk, &home),
            None => agents_host_for_plugin(desk, &item.get()),
        };
        host.map(|h| h.agents()).unwrap_or_default()
    };
    let read_model = move || PluginAgentModel::from_value(&cur_val()).unwrap_or_default();
    let save_model = move |next: PluginAgentModel| send_cfg(next.to_value());
    agent_model_control(agents_provider, lbl_reactive, about_reactive, read_model, save_model)
}

/// Decoupled Agent → Model → Effort control composed purely from Icebow's `setting` and `pick` UI
/// primitives so it adapts automatically across desktop and compact mobile layouts.
pub(super) fn agent_model_control(
    agents_provider: impl Fn() -> Vec<AgentOffer> + Copy + 'static,
    lbl_reactive: impl Fn() -> SharedString + Copy + 'static,
    about_reactive: impl Fn() -> SharedString + Copy + 'static,
    cur_val: impl Fn() -> PluginAgentModel + Copy + 'static,
    on_save: impl Fn(PluginAgentModel) + Copy + 'static,
) -> AnyElement {
    let agent_choices = move || {
        let offers = agents_provider();
        let saved = cur_val().agent;
        agent_picks(&offers, &saved)
    };
    let agent_picker = pick(
        PickStyle::Standard,
        lbl_reactive,
        agent_choices,
        move || SharedString::from(cur_val().agent),
        || false,
        move |chosen: &SharedString| {
            let next = with_agent_changed(&untracked(cur_val), chosen.as_str());
            on_save(next);
        },
    );
    let agent_row = setting(lbl_reactive, about_reactive, agent_picker, compact());

    let sub_rows = dynamic(move || {
        let saved = cur_val();
        if saved.agent.is_empty() {
            return view().into_element();
        }
        let offers = agents_provider();
        let mut children: Vec<AnyElement> = Vec::new();
        for (kind, label_key, current_opt) in [
            (OptionKind::Model, "settings.schedules.model", saved.model.as_str()),
            (OptionKind::Effort, "settings.schedules.effort", saved.effort.as_str()),
        ] {
            if option_picks(&offers, &saved.agent, kind, current_opt).is_none() {
                continue;
            }
            let choices = move || {
                let offers = agents_provider();
                let cur = cur_val();
                let val = match kind {
                    OptionKind::Model => cur.model.as_str(),
                    OptionKind::Effort => cur.effort.as_str(),
                };
                option_picks(&offers, &cur.agent, kind, val).unwrap_or_default()
            };
            let selected = move || {
                let cur = cur_val();
                let val = match kind {
                    OptionKind::Model => cur.model,
                    OptionKind::Effort => cur.effort,
                };
                SharedString::from(val)
            };
            let picker = pick(
                PickStyle::Standard,
                move || tr(label_key),
                choices,
                selected,
                || false,
                move |chosen: &SharedString| {
                    let next = with_option_changed(&untracked(cur_val), kind, chosen.as_str());
                    on_save(next);
                },
            );
            children.push(setting(Tr(label_key), "", picker, compact()).into_element());
        }
        if children.is_empty() {
            return view().into_element();
        }
        view().pl_3().border_l(px(1.0)).border_color(crate::ui::paint::BORDER).gap_1().children(children).into_element()
    });

    view().gap_1p5().child(agent_row).child(sub_rows).into_element()
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentOption, OptionChoice};

    use super::*;

    fn sample_offers() -> Vec<AgentOffer> {
        vec![
            AgentOffer {
                id: "claude-agent-acp".into(),
                name: "Claude Code".into(),
                found: true,
                options: vec![
                    AgentOption {
                        id: "model".into(),
                        name: "Model".into(),
                        about: String::new(),
                        category: "model".into(),
                        current: "claude-sonnet-4-6".into(),
                        chosen: String::new(),
                        choices: vec![
                            OptionChoice {
                                value: "claude-sonnet-4-6".into(),
                                name: "Sonnet".into(),
                                about: String::new(),
                            },
                            OptionChoice { value: "claude-opus-4-6".into(), name: "Opus".into(), about: String::new() },
                        ],
                    },
                    AgentOption {
                        id: "effort".into(),
                        name: "Effort".into(),
                        about: String::new(),
                        category: "thought_level".into(),
                        current: "medium".into(),
                        chosen: String::new(),
                        choices: vec![
                            OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                            OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                        ],
                    },
                ],
                ..AgentOffer::default()
            },
            AgentOffer { id: "codex-acp".into(), name: "Codex".into(), found: true, ..AgentOffer::default() },
        ]
    }

    #[test]
    fn picks_include_defaults_and_preserve_offline_saved_values() {
        let offers = sample_offers();
        let agents = agent_picks(&offers, "agy");
        assert_eq!(agents.len(), 4);
        assert_eq!(agents[0].key.as_str(), "");
        assert_eq!(agents[1].key.as_str(), "claude-agent-acp");
        assert_eq!(agents[2].key.as_str(), "codex-acp");
        assert_eq!(agents[3].key.as_str(), "agy", "missing saved agent stays visible so nothing silently vanishes");

        let models = option_picks(&offers, "claude-agent-acp", OptionKind::Model, "legacy-model").unwrap();
        assert_eq!(models[0].key.as_str(), "");
        assert_eq!(models[1].key.as_str(), "claude-sonnet-4-6");
        assert_eq!(models[2].key.as_str(), "claude-opus-4-6");
        assert_eq!(models[3].key.as_str(), "legacy-model");

        assert!(
            option_picks(&offers, "codex-acp", OptionKind::Model, "").is_none(),
            "hide model row when agent advertises no models and none is saved"
        );
        let fallback_only = option_picks(&offers, "codex-acp", OptionKind::Model, "gpt-5.4").unwrap();
        assert_eq!(fallback_only.len(), 2);
        assert_eq!(fallback_only[1].key.as_str(), "gpt-5.4");
    }

    #[test]
    fn switching_agent_resets_model_and_effort_and_clearing_agent_empties_selection() {
        let cur = PluginAgentModel {
            agent: "claude-agent-acp".into(),
            model: "claude-opus-4-6".into(),
            effort: "high".into(),
        };
        let switched = with_agent_changed(&cur, "codex-acp");
        assert_eq!(
            switched,
            PluginAgentModel { agent: "codex-acp".into(), model: String::new(), effort: String::new() }
        );

        let cleared = with_agent_changed(&cur, "");
        assert!(cleared.is_empty());

        let updated = with_option_changed(&cur, OptionKind::Effort, "low");
        assert_eq!(updated.model, "claude-opus-4-6");
        assert_eq!(updated.effort, "low");
    }

    #[test]
    fn headless_agent_model_control_cascades_model_and_effort_rows() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn AgentModelBench() -> impl IntoElement {
            let value = signal(PluginAgentModel::default());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let control = agent_model_control(
                    sample_offers,
                    || SharedString::from("Agent & model"),
                    || SharedString::from("Used for new replies"),
                    move || value.get(),
                    move |next| value.set(next),
                );
                let switch_to_claude = nsh_base::button()
                    .accessibility_label("pick-claude")
                    .on_press(move || value.set(with_agent_changed(&value.get_untracked(), "claude-agent-acp")))
                    .child(text("pick-claude"));
                let clear_agent = nsh_base::button()
                    .accessibility_label("pick-default")
                    .on_press(move || value.set(with_agent_changed(&value.get_untracked(), "")))
                    .child(text("pick-default"));
                view().p_4().gap_2().child(control).child(switch_to_claude).child(clear_agent)
            })
        }

        let mut config = EngineConfig::new(Root::of::<AgentModelBench>().translations(crate::i18n::translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        app.wait_for("text:Agent & model")?;
        app.wait_for("text:The usual one")?;
        assert_eq!(app.screen().count("text:/^Effort$/")?, 0, "effort row stays hidden when host default is chosen");

        app.press("label:pick-claude >> nth=0")?;
        app.wait_for("text:Claude Code")?;
        app.wait_for("text:/^Model$/")?;
        app.wait_for("text:/^Effort$/")?;

        app.press("label:pick-default >> nth=0")?;
        app.wait_for("text:The usual one")?;
        assert_eq!(app.screen().count("text:/^Effort$/")?, 0, "clearing agent hides effort row again");
        Ok(())
    }
}
