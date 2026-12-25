//! The bar under a session shown in the Stage: what is written to it, what goes along, and the
//! model and effort it works with.

use crate::i18n::l;

use icebow_proto::{SessionId, SessionState};
use nsh_core::{keymap::When, prelude::*};

use super::{
    agent::choosable_options,
    attach::{add, attached_row, remote_files, ways_to_add},
};
use crate::{
    desk::{AttachKind, AttachTo, Desk},
    host::Host,
    ui::{Given, Line, LineField, Stop, add_menu, agent_tag},
};

/// The Line of session `id` in the Stage. It holds its own words and files, so the main Line keeps
/// what is written there.
pub(in crate::screens::sessions) fn reply_bar(desk: Desk, host: Host, id: SessionId) -> impl IntoElement {
    let reply = desk.reply_to(host, &id);
    let id = stored(id);
    let session = move || id.with(|id| host.session(id));
    let to = move || AttachTo::Reply(reply);
    let field = LineField::named("stage-reply", "app.sessions_beside.reply_to_side_session");
    field.bind_while_focused(move || {
        let takes = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("escape", takes, move |_| field.blur());
    });
    let agent = move || SharedString::from(session().map(|session| session.agent).unwrap_or_default());
    let options = computed(move || {
        session().map(|session| choosable_options(&host.options_of(&session), &session.chosen)).unwrap_or_default()
    });
    let remote_files_open = signal(false);
    let line = Line {
        draft: reply.draft(),
        quotes: signal(Vec::new()),
        predicts: || None,
        asks: l("app.sessions_beside.reply_to_this_session"),
        field,
        ready: move || host.looks_connected(),
        on_send: move |text: String| host.send_reply(&id.get(), text, reply),
        on_talk: None,
        talking: None,
        voice_level: None,
        stop: Some(Stop {
            going: Box::new(move || {
                session().is_some_and(|s| matches!(s.state, SessionState::Running | SessionState::Waiting))
            }),
            on_stop: Box::new(move || host.stop(&id.get())),
        }),
        over: Some(
            attached_row(move || host, move || reply.attached(), move |key| desk.take_off(&to(), key)).into_element(),
        ),
        has_files: Some(Box::new(move || reply.has_attached())),
        on_files: Some(Box::new(move |given: Given| desk.attach_given(to(), given))),
        on_choose_files: Some(Box::new(move || desk.choose_attachment(to(), AttachKind::Files))),
        takes_return: None,
        naming: None,
        spell_check: Some(std::rc::Rc::new(move || desk.prefs().spell_check())),
        picture_at: None,
    }
    .build(
        Some(add_menu(move || ways_to_add(host), move |way| add(desk, host, to(), way, remote_files_open))),
        Some(when(move || !agent().is_empty(), move || agent_tag(agent, move || options.get()))),
        None::<View>,
    );
    view().flex_shrink_0().px_4().pt_1().pb_4().test_id("stage-reply-bar").child(line).child(remote_files(
        move || host,
        remote_files_open,
        move |items| {
            reply.attach(items.into_iter().map(crate::drafts::DraftAttachment::Remote));
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use icebow_client::{Link, Update};
    use icebow_proto::{AgentOffer, AgentOption, Chosen, HostSettings, OptionChoice, SessionSummary};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;
    use crate::screens::sessions::inbox::gone;

    const TASK: &str = "Improve cloud repository entry points";

    #[component]
    fn ReplyHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-stage-reply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let option = |id: &str, choices: &[(&str, &str)]| AgentOption {
            id: id.into(),
            name: id.into(),
            about: String::new(),
            category: id.into(),
            choices: choices
                .iter()
                .map(|(value, name)| OptionChoice {
                    value: (*value).into(),
                    name: (*name).into(),
                    about: String::new(),
                })
                .collect(),
            current: choices[0].0.into(),
            chosen: String::new(),
        };
        let options = vec![
            option("model", &[("sonnet", "Sonnet"), ("opus", "Opus")]),
            option("thought_level", &[("low", "Low"), ("high", "High")]),
        ];
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            agents: vec![AgentOffer {
                id: "claude-agent-acp".into(),
                name: "Claude Code".into(),
                found: true,
                options,
                ..AgentOffer::default()
            }],
            ..HostSettings::default()
        })));
        let id = SessionId("w-side01".into());
        let picked = |id: &str, value: &str| Chosen { id: id.into(), value: value.into() };
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            title: TASK.into(),
            state: SessionState::Running,
            agent: "Claude Code".into(),
            chosen: vec![picked("model", "opus"), picked("thought_level", "high")],
            ..gone(&id)
        }]));
        // What the main Line holds is no part of the reply.
        desk.drafts()
            .restore_new_session(crate::drafts::Unsent { draft: "For the main session".into(), ..Default::default() });
        let reply = desk.reply_to(host, &id);
        let refused = move || {
            reply.put_back(crate::drafts::Unsent {
                draft: "Check the tests too".into(),
                attached: vec![crate::drafts::DraftAttachment::Local("desk/notes.txt".into())],
                ..Default::default()
            });
        };
        let main_line = move || desk.drafts().draft().get();
        let mains = move || SharedString::from(format!("Main attachments: {}", desk.drafts().attached().len()));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(nsh_base::button().test_id("refuse").on_press(refused).child(text("Refuse")))
                .child(text(main_line))
                .child(text(mains))
                .child(reply_bar(desk, host, id.clone()))
        })
    }

    #[test]
    fn a_stage_reply_says_its_model_and_keeps_its_own_words_and_files() {
        let mut config = EngineConfig::new(Root::of::<ReplyHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(400.0), Points(500.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:stage-reply").unwrap();
        app.wait_for("text:Opus").unwrap();
        app.wait_for("text:High").unwrap();
        assert_eq!(app.screen().count(&format!("text:/{TASK}/")).unwrap(), 0, "the task is no hint of the field");

        // Running with nothing written it offers Stop, and Send once a file alone is attached.
        app.wait_for("id:stage-reply-stop").unwrap();
        let mut shot = PasteEvent::new("");
        shot.files = vec![PastedFile::image(vec![1, 2, 3])];
        app.paste("id:stage-reply", &shot).unwrap();
        app.wait_for("label:Attached: Pasted image.png").unwrap();
        app.wait_for("id:stage-reply-send").unwrap();
        app.wait_for("text:Main attachments: 0").unwrap();
        app.press("label:Take off Pasted image.png").unwrap();
        app.wait_for_gone("label:Attached: Pasted image.png", Duration::from_secs(5)).unwrap();

        // What was not sent comes back here, words and files, and not in the main Line.
        app.press("id:refuse").unwrap();
        app.wait_for("label:Attached: notes.txt").unwrap();
        app.wait_for("text:Check the tests too").unwrap();
        app.wait_for("text:For the main session").unwrap();
        app.wait_for("text:Main attachments: 0").unwrap();
    }
}
