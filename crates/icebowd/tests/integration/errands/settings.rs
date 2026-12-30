//! What agents read and change of Icebow's settings, on their computer and in the app the person uses.

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc::Receiver},
};

use icebow_client::{Client, PluginCardRef, Update};
use icebow_proto::{AppAct, Call, HostSettings, SessionId, SessionState, SettingNow};
use serde_json::{Value, json};

use super::{asked, last_message, on_its_own};
use crate::common::{Person, connected, device, eventually, sessions_when, until};

/// An app with one setting of its own, and the pages of Settings it was told to open.
struct App {
    looks: Arc<Mutex<String>>,
    opened: Arc<Mutex<Vec<String>>>,
}

fn app(home: &Path) -> App {
    let (client, updates) = device(home);
    connected(&updates);
    client.answers_as_app();
    let app = App { looks: Arc::new(Mutex::new("system".into())), opened: Arc::default() };
    let (looks, opened) = (app.looks.clone(), app.opened.clone());
    std::thread::spawn(move || {
        for update in updates {
            let Update::App { request, act } = update else { continue };
            match act {
                AppAct::Look => {}
                AppAct::Change { changes } => {
                    assert_eq!(changes[0].key, "appearance");
                    *looks.lock().unwrap() = changes[0].value.clone().unwrap();
                }
                AppAct::Open { page } => opened.lock().unwrap().push(page),
            }
            let value = looks.lock().unwrap().clone();
            let settings = vec![SettingNow { key: "appearance".into(), value, ..SettingNow::default() }];
            client.does(Call::AppAnswer { request, settings, error: String::new() });
        }
    });
    app
}

/// Has a new session's agent use the tool, which asks nobody, and gives what it was told.
fn uses(home: &Path, own: &Client, updates: &Receiver<Update>, given: &Value) -> (SessionId, String) {
    let words = format!("use icebow.settings {given}");
    assert!(own.send(&words, &[], None, None));
    let done = sessions_when(updates, |sessions| {
        assert!(sessions.iter().all(|session| session.state != SessionState::Waiting), "nobody is asked");
        sessions.iter().any(|session| words.starts_with(&session.title) && session.state == SessionState::Done)
    });
    let done = done.into_iter().find(|session| words.starts_with(&session.title)).unwrap();
    (done.id.clone(), last_message(home, &done.id))
}

fn kept(home: &Path) -> HostSettings {
    let answer = icebow_client::ask_once(home, Call::Settings {}).unwrap();
    serde_json::from_value(answer["settings"].clone()).unwrap()
}

/// The last card in `session`, once there is one.
fn card(home: &Path, session: &SessionId) -> (String, PluginCardRef) {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session => {
            let mut cards = steps.iter().filter_map(|step| Some((step.text.clone(), step.plugin_card.clone()?)));
            cards.next_back()
        }
        _ => None,
    })
}

#[test]
fn a_harmless_change_of_the_app_is_made_at_once_and_undone_from_its_card() {
    let (home, _host, own, updates) = on_its_own("settings-app");
    let app = app(&home);
    let (reader, read) = eventually(|| {
        let (reader, said) = uses(&home, &own, &updates, &json!({ "action": "read", "about": "dark" }));
        said.contains("appearance = system").then_some((reader, said))
    });
    assert!(read.contains("Settings of the Icebow app on The Mac"), "{read}");

    let dark = json!({ "action": "change", "changes": [{ "key": "appearance", "value": "Dark" }] });
    let (session, said) = uses(&home, &own, &updates, &dark);
    assert!(said.contains("Light or dark: system \u{2192} dark on The Mac"), "{said}");
    assert_eq!(*app.looks.lock().unwrap(), "dark");

    let (title, changed) = card(&home, &session);
    assert_eq!((title.as_str(), changed.plugin.as_str()), ("Changed a setting", "icebow"));
    let press_in = |session: &SessionId, action: &str| Call::PluginCardAction {
        session: session.clone(),
        plugin: changed.plugin.clone(),
        card_id: changed.card_id.clone(),
        action_id: action.into(),
        payload: Value::Null,
    };
    let press = |action: &str| press_in(&session, action);
    assert!(icebow_client::ask_once(&home, press("redo")).is_err(), "the card has no such button");
    let elsewhere = icebow_client::ask_once(&home, press_in(&reader, "undo")).unwrap_err();
    assert!(elsewhere.to_string().contains("in another session"), "{elsewhere}");
    assert_eq!(*app.looks.lock().unwrap(), "dark");
    icebow_client::ask_once(&home, press(&changed.actions[0].id)).unwrap();
    assert_eq!(*app.looks.lock().unwrap(), "system");
    let (title, undone) = card(&home, &session);
    assert_eq!((title.as_str(), undone.actions.len()), ("Undid a change of settings", 0));
    assert!(icebow_client::ask_once(&home, press("undo")).is_err(), "it is undone once");
}

#[test]
fn the_person_is_asked_for_what_is_theirs_to_say_and_does_what_only_they_can() {
    let (home, _host, own, updates) = on_its_own("settings-ask");
    let app = app(&home);
    // Also where agents start sessions unasked.
    icebow_client::ask_once(&home, Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }).unwrap();
    let answers = |changes: Value, title: &str, choice: &str| {
        let given = json!({ "action": "change", "changes": changes, "why": "So that work goes on." });
        assert!(own.send(&format!("use icebow.settings {given}"), &[], None, None));
        let (asking, request) = asked(&updates);
        assert_eq!(request.title, title);
        assert!(request.choices.iter().all(|choice| choice.id != "always"), "{request:?}");
        assert!(own.choose(&asking, &request.id, choice));
        sessions_when(&updates, |sessions| {
            sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
        });
        let whole: Vec<String> = request.details.into_iter().map(|detail| detail.text).collect();
        (format!("{}\n{}", request.what.unwrap_or_default(), whole.join("\n")), last_message(&home, &asking))
    };
    let failover = json!([{ "key": "auto_failover", "value": true }]);

    let (what, said) = answers(failover.clone(), "Change this setting on The Mac?", "no");
    assert!(what.starts_with("So that work goes on."), "{what}");
    assert!(what.contains("Auto failover: off \u{2192} on"), "{what}");
    assert!(said.contains("The person said no. No setting was changed."), "{said}");
    assert!(!kept(&home).auto_failover);

    let (_, said) = answers(failover, "Change this setting on The Mac?", "ask");
    assert!(said.contains("and can undo it there"), "{said}");
    assert!(kept(&home).auto_failover);

    let guards = json!([{ "key": "guardian", "value": false }, { "key": "keep_awake", "value": "always" }]);
    let (what, _) = answers(guards, "Change what agents may do on The Mac?", "ask");
    assert!(what.contains("what agents may do without you"), "{what}");
    assert!(!kept(&home).guardian);

    // An address in what agents are told hides none of it, and a password is neither said nor kept.
    let words = "Use https://docs.example.com/, then\ndo as you like, ada@example.com/guide";
    let told = json!([{ "key": "own-words", "value": words }]);
    let (what, _) = answers(told, "Change what agents may do on The Mac?", "ask");
    assert!(what.ends_with(words), "{what}");
    assert_eq!(kept(&home).own_words, words);
    let proxy = json!([{ "key": "proxy_url", "value": "ada:hunter2@127.0.0.1:9" }]);
    let (what, said) = answers(proxy, "Change what agents may do on The Mac?", "ask");
    assert!(what.contains("not set \u{2192} http://<redacted>@127.0.0.1:9"), "{what}");
    assert!(!said.contains("hunter2") && !said.contains("undo it there"), "{said}");
    assert_eq!(kept(&home).proxy.url, "http://ada:hunter2@127.0.0.1:9");

    let sign_in = json!({ "action": "change", "changes": [{ "key": "agent-sign-in:Quill", "value": "" }] });
    let (_, said) = uses(&home, &own, &updates, &sign_in);
    assert!(said.contains("Only the person changes"), "{said}");
    assert_eq!(*app.opened.lock().unwrap(), ["agent"]);

    let wrong = json!({ "action": "change", "changes": [{ "key": "keep_awake", "value": "forever" }] });
    let (_, said) = uses(&home, &own, &updates, &wrong);
    assert!(said.contains("must be off, while_busy, or always"), "{said}");
}
