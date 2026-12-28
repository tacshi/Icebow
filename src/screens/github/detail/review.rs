//! What the foot of a pull request asks before it is reviewed: which model reads it, or what should
//! change.

use icebow_proto::{Call, Chosen, OptionKind, PullDetail, ReviewVerdict};
use nsh_core::prelude::*;

use super::{
    super::markdown::pr_changes_prompt,
    panel::{PanelKeys, cancel_button, panel_block, submit_button},
    shown::{Shown, Work},
};
use crate::{
    host::{AfterAct, ForgeAct, Host},
    i18n::tr,
    ui::{Pick, PickStyle, check_option, gh_words_field, pick},
};

/// Asks for a review of `pull` that approves it or not, at the commit shown, and does `after` once it
/// is there.
pub(super) fn answer(
    shown: Shown,
    pull: &PullDetail,
    verdict: ReviewVerdict,
    body: String,
    after: Option<AfterAct>,
) -> bool {
    let act = if verdict == ReviewVerdict::Approve { ForgeAct::Approve } else { ForgeAct::RequestChanges };
    let call = Call::GitHubReview {
        project: shown.project(),
        number: shown.number(),
        verdict,
        body,
        expected_head_sha: Some(pull.summary.head_sha.clone()),
        session: None,
    };
    shown.act_then(act, call, after)
}

/// Asks what should change in `pull`, kept in `words`, and whether a session makes those changes.
pub(super) fn changes_panel(
    shown: Shown,
    pull: PullDetail,
    words: Signal<String>,
    close: impl Fn() + Copy + 'static,
) -> View {
    let pull = stored(pull);
    let hands_over = signal(true);
    let ready = move || !words.with(|words| words.trim().is_empty());
    let submit = move || {
        let body = words.get_untracked().trim().to_owned();
        !body.is_empty()
            && batch(|| {
                let pull = pull.get();
                let hand_over =
                    || Work::on_pull(&pull, pr_changes_prompt(&pull, &body)).handing_over(shown, &pull.summary);
                let after = hands_over.get_untracked().then(hand_over);
                let asked = answer(shown, &pull, ReviewVerdict::RequestChanges, body, after);
                if asked {
                    close();
                }
                asked
            })
    };
    let keys = PanelKeys::register(submit, close);
    let field = gh_words_field(
        || tr("app.github_detail.what_should_change"),
        move || words.get(),
        move |text| words.set(text),
        close,
    );
    let hand_over = check_option(
        tr("app.github_detail.start_a_session_to_make_these_changes"),
        move || hands_over.get(),
        move |on| hands_over.set(on),
    );
    let actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(submit_button(tr("app.github_detail.request_changes"), keys, ready, submit))
        .child(cancel_button(keys, close));
    panel_block(
        tr("app.github_detail.request_changes"),
        view().gap_2p5().child(field).child(view().mx(px(-8.0)).child(hand_over)).child(actions),
    )
}

/// Asks which provider and model reads the pull request, and starts with those.
pub(super) fn review_picker(
    host: Host,
    title: SharedString,
    start: impl Fn(String, Vec<Chosen>) + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> View {
    let provider = signal(String::new());
    let model = signal(String::new());
    let agents = computed(move || host.agents());
    let active = computed(move || {
        let id = provider.get();
        agents.with(|all| match all.as_slice() {
            [only] => Some(only.id.clone()),
            _ => all.iter().find(|a| a.id == id).map(|a| a.id.clone()),
        })
    });
    let option = computed(move || {
        let id = active.get()?;
        agents.with(|all| {
            let agent = all.iter().find(|a| a.id == id)?;
            agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model) && !o.choices.is_empty()).cloned()
        })
    });
    let no_models = move || option.with(Option::is_none);
    let providers = pick(
        PickStyle::Compact,
        || tr("sessions.asks.errand.provider"),
        move || {
            agents
                .get()
                .into_iter()
                .map(|a| Pick { key: a.id.into(), name: a.name.into(), about: SharedString::default() })
                .collect()
        },
        move || active.get().map_or_else(|| tr("sessions.asks.errand.provider"), SharedString::from),
        move || agents.with(|all| all.len() < 2),
        move |key| {
            model.set(String::new());
            provider.set(key.to_string());
        },
    );
    let choices = pick(
        PickStyle::Compact,
        || tr("sessions.asks.errand.model"),
        move || {
            option
                .get()
                .into_iter()
                .flat_map(|o| o.choices)
                .map(|c| Pick { key: c.value.into(), name: c.name.into(), about: c.about.into() })
                .collect()
        },
        move || {
            if active.get().is_some() && no_models() {
                tr("common.default")
            } else if model.get().is_empty() {
                tr("sessions.asks.errand.model")
            } else {
                model.get().into()
            }
        },
        no_models,
        move |key| model.set(key.to_string()),
    );
    let selection = move || {
        let id = active.get()?;
        let chosen = option.with(|opt| {
            let Some(opt) = opt else { return Some(Vec::new()) };
            let value = model.get();
            (!value.is_empty() && opt.choices.iter().any(|c| c.value == value))
                .then(|| vec![Chosen { id: opt.id.clone(), value }])
        })?;
        Some((id, chosen))
    };
    let confirm = move || {
        let Some((id, chosen)) = untracked(selection) else { return false };
        batch(|| {
            close();
            start(id, chosen);
        });
        true
    };
    let keys = PanelKeys::register(confirm, close);
    let actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(providers)
        .child(choices)
        .child(submit_button(tr("app.github_detail.start_review"), keys, move || selection().is_some(), confirm))
        .child(cancel_button(keys, close));
    panel_block(title, actions)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::ui::{Size, Type, Variant, button, label};

    #[test]
    fn review_picker_requires_a_matching_model_and_only_starts_on_confirmation() {
        use icebow_client::Update;
        use icebow_proto::{AgentOffer, AgentOption, HostSettings, OptionChoice};
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;

        #[component]
        fn ReviewHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-review-picker-{}", std::process::id()));
            let desk = crate::desk::Desk::test_with_homes(&[home]);
            let host = desk.hosts()[0];
            let agent = |name: &str| AgentOffer {
                id: name.to_lowercase(),
                name: name.into(),
                found: true,
                options: vec![AgentOption {
                    id: format!("{name}-model"),
                    category: "model".into(),
                    choices: vec![OptionChoice {
                        value: "shared".into(),
                        name: "Shared model".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
            host.hear_for_test(Update::Settings(Box::new(HostSettings {
                agents: vec![agent("First"), agent("Second")],
                ..Default::default()
            })));
            let reviewing = signal(false);
            let result = signal(SharedString::default());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .justify_end()
                    .child(label(move || result.get(), Type::Body))
                    .child(button(Variant::Default, Size::Sm, "Open").on_press(move || reviewing.set(true)))
                    .child(when(
                        move || reviewing.get(),
                        move || {
                            review_picker(
                                host,
                                "Review".into(),
                                move |id, chosen| {
                                    result.set(format!("{} {} {}", id, chosen[0].id, chosen[0].value).into());
                                },
                                move || reviewing.set(false),
                            )
                        },
                    ))
            })
        }
        let mut config = EngineConfig::new(Root::of::<ReviewHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(720.0), Points(640.0));
        let mut app = Headless::start(config).unwrap();
        let press = |app: &mut Headless, selector: &str| {
            app.wait_for(selector).unwrap();
            app.press(selector).unwrap();
        };
        for cancel in [true, false] {
            press(&mut app, "text:Open");
            press(&mut app, "text:Provider");
            press(&mut app, "label:Provider: First");
            press(&mut app, "text:Model");
            press(&mut app, "label:Model: Shared model");
            if cancel {
                press(&mut app, "text:Cancel");
                app.wait_for_gone("text:Cancel", Duration::from_secs(2)).unwrap();
                assert_eq!(app.screen().count("text:first First-model shared").unwrap(), 0);
            }
        }
        app.wait_for_gone("label:Provider: Second", Duration::from_secs(2)).unwrap();
        press(&mut app, "label:Provider: First");
        press(&mut app, "label:Provider: Second");
        app.wait_for("text:Model").unwrap();
        assert!(app.press("text:Start review").is_err());
        press(&mut app, "text:Model");
        press(&mut app, "label:Model: Shared model");
        press(&mut app, "text:Start review");
        app.wait_for("text:second Second-model shared").unwrap();
    }
}
