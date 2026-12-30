//! An agent with a model and an effort of it, as one value: `codex-acp, gpt-5, high`.

use icebow_proto::{AgentOffer, OptionKind, PluginAgentModel, match_option_choice};

/// `text` as the pick it is.
pub(super) fn read(text: &str) -> PluginAgentModel {
    let mut parts = text.splitn(3, ',').map(|part| part.trim().to_owned());
    let mut part = || parts.next().unwrap_or_default();
    PluginAgentModel { agent: part(), model: part(), effort: part() }.normalized()
}

pub(super) fn text(pick: &PluginAgentModel) -> String {
    let all = [&pick.agent, &pick.model, &pick.effort].map(String::as_str).join(", ");
    all.trim_end_matches([',', ' ']).to_owned()
}

/// What `asked` picks of `agents`, by their ids or names. What is not there is said now: a plugin
/// finds out only once it starts a session with it.
pub(super) fn picked(agents: &[AgentOffer], asked: &str) -> Result<String, String> {
    let pick = read(asked);
    if pick.is_empty() {
        let more = asked.split(',').skip(1).any(|part| !part.trim().is_empty());
        return if more { Err("Name the agent whose model it is.".to_owned()) } else { Ok(String::new()) };
    }
    let Some(agent) = find(agents, &pick.agent) else {
        return Err(format!("There is no agent {} to use there. There is: {}.", pick.agent, told(agents)));
    };
    let model = choice(agent, OptionKind::Model, &pick.model)?;
    let effort = choice(agent, OptionKind::Effort, &pick.effort)?;
    Ok(text(&PluginAgentModel { agent: agent.id.clone(), model, effort }))
}

/// `value` as the person knows it, by the names of what is there.
pub(super) fn named(agents: &[AgentOffer], value: &str) -> String {
    let pick = read(value);
    let Some(agent) = find(agents, &pick.agent) else { return value.to_owned() };
    let name = |kind, value: &str| {
        let option = agent.options.iter().find(|option| option.kind() == Some(kind));
        let found = option.and_then(|option| Some(option.choice_display_name(match_option_choice(option, value)?)));
        found.unwrap_or(value).to_owned()
    };
    let (model, effort) = (name(OptionKind::Model, &pick.model), name(OptionKind::Effort, &pick.effort));
    let named = [agent.name.clone(), model, effort];
    named.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

/// What such a value can be, in words.
pub(super) fn takes(agents: &[AgentOffer]) -> String {
    format!(
        "<agent>, <model>, <effort>, the last two only if wanted, or \"\" for the usual agent. The agents: {}. Their \
         models are in list_agents",
        told(agents)
    )
}

fn told(agents: &[AgentOffer]) -> String {
    agents.iter().map(|agent| format!("{} ({})", agent.id, agent.name)).collect::<Vec<_>>().join(", ")
}

fn find<'a>(agents: &'a [AgentOffer], wanted: &str) -> Option<&'a AgentOffer> {
    agents.iter().find(|agent| agent.id == wanted || agent.name.eq_ignore_ascii_case(wanted))
}

fn choice(agent: &AgentOffer, kind: OptionKind, wanted: &str) -> Result<String, String> {
    if wanted.is_empty() {
        return Ok(String::new());
    }
    let what = match kind {
        OptionKind::Model => "model",
        OptionKind::Effort => "effort",
    };
    let Some(option) = agent.options.iter().find(|option| option.kind() == Some(kind)) else {
        return Err(format!("{} tells of no {what} to choose there. Leave it out.", agent.name));
    };
    let found = match_option_choice(option, wanted).map(|choice| choice.value.clone());
    found.ok_or_else(|| {
        let there: Vec<&str> = option.choices.iter().map(|choice| choice.value.as_str()).collect();
        format!("{} has no {what} {wanted}. There is: {}.", agent.name, there.join(", "))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use super::*;

    fn agents() -> Vec<AgentOffer> {
        let option = |id: &str, value: &str, name: &str| {
            from_value(json!({ "id": id, "name": id, "choices": [{ "value": value, "name": name }] })).unwrap()
        };
        let options = vec![option("model", "quill-5", "Quill 5"), option("effort", "high", "High")];
        let agent = |id: &str, name: &str| AgentOffer { id: id.into(), name: name.into(), ..AgentOffer::default() };
        vec![AgentOffer { options, ..agent("quill-acp", "Quill") }, agent("wren-acp", "Wren")]
    }

    #[test]
    fn a_pick_is_kept_by_ids_and_read_by_names() {
        let agents = agents();
        let kept = |asked: &str| picked(&agents, asked).unwrap();
        for (asked, value, name) in [
            ("quill, Quill 5, HIGH", "quill-acp, quill-5, high", "Quill, Quill 5, High"),
            ("quill-acp,,high", "quill-acp, , high", "Quill, High"),
            ("Quill, quill-5", "quill-acp, quill-5", "Quill, Quill 5"),
            ("wren-acp", "wren-acp", "Wren"),
        ] {
            assert_eq!((kept(asked).as_str(), named(&agents, value).as_str()), (value, name), "{asked}");
            assert_eq!(text(&read(value)), value, "{asked}");
        }
        assert_eq!((kept(" "), kept("auto")), (String::new(), String::new()));
        assert_eq!(named(&agents, "heron, heron-1"), "heron, heron-1", "one that is gone is told as it is kept");
    }

    #[test]
    fn what_is_not_there_is_not_asked_about() {
        let why = |asked: &str| picked(&agents(), asked).unwrap_err();
        assert!(why("heron").contains("quill-acp (Quill), wren-acp (Wren)"));
        assert!(why("quill, quill-9").contains("There is: quill-5"));
        assert!(why("quill, quill-5, high, really").contains("no effort"));
        assert!(why("wren, wren-1").contains("Leave it out"));
        assert!(why(", quill-5").contains("Name the agent"));
    }
}
