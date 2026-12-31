//! What makes out what is dictated on this device: its own speech recognition, or a recognizer that a
//! plugin of one of the person's computers has.

use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{Tr, l, tr, tr_args, tr_args_string, tr_string},
    plugins::speech::{OfferedRecognizer, name_of_missing, not_ready},
    prefs::{RecognizerKey, i18n::AppLanguage},
    ui::{Pick, PickStyle, pick, rule, setting},
    voice,
};

/// The rows of General about dictation, each under a rule. There are none while the device's own
/// recognition is all there is to choose.
pub(super) fn rows(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let shown = move || voice::available() && (prefs.recognizer().is_some() || !desk.offered_recognizers().is_empty());
    when(shown, move || view().child(rule()).child(choices(desk)))
}

fn choices(desk: Desk) -> impl IntoElement {
    view()
        .child(recognizer_row(desk))
        .child(when(move || computers(desk).len() > 2, move || view().child(rule()).child(computer_row(desk))))
}

fn chosen(desk: Desk) -> Option<OfferedRecognizer> {
    desk.offered_recognizer(&desk.prefs().recognizer()?)
}

/// The languages a recognizer knows, or how many when they are too many to name. Nothing when it takes
/// any.
fn languages(tags: &[String]) -> Option<String> {
    const NAMED: usize = 4;
    let name = |tag: &String| {
        AppLanguage::from_key(tag).map_or_else(|| tag.clone(), |language| language.picker_name().to_string())
    };
    match tags.len() {
        0 => None,
        1..=NAMED => Some(tags.iter().map(name).collect::<Vec<_>>().join(", ")),
        count => Some(tr_args_string("settings.general.speech.languages", &[("count", &count)])),
    }
}

/// Whose it is, what it knows, where it is used and whether it can use the internet, or why it can't be
/// used now.
fn about(one: &OfferedRecognizer, named: &str) -> SharedString {
    let by = (one.by != one.name).then(|| one.by.clone());
    let mut parts: Vec<String> = by.into_iter().chain(languages(&one.languages)).collect();
    match one.used_on(named) {
        None => parts.push(tr_string("app.dictation.not_connected")),
        Some((host, state)) => {
            parts.push(tr_args_string("settings.general.speech.on", &[("name", &host.computer_name())]));
            let internet =
                if one.online { "settings.general.speech.online" } else { "settings.general.speech.offline" };
            parts.push(not_ready(state).unwrap_or_else(|| tr_string(internet)));
        }
    }
    parts.join(" · ").into()
}

fn recognizer_row(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let own = || Pick {
        key: SharedString::default(),
        name: tr("settings.general.speech.own"),
        about: SharedString::default(),
    };
    let all = move || {
        let offered = desk.offered_recognizers();
        let gone = prefs.recognizer().filter(|key| offered.iter().all(|one| one.key != *key)).map(|key| Pick {
            key: key.to_string().into(),
            name: tr_args("settings.general.editor.not_found_name", &[("name", &name_of_missing(&key))]),
            about: tr("app.dictation.not_connected"),
        });
        let offered = offered.iter().map(|one| Pick {
            key: one.key.to_string().into(),
            name: one.name.clone().into(),
            about: about(one, ""),
        });
        [own()].into_iter().chain(offered).chain(gone).collect::<Vec<_>>()
    };
    setting(
        Tr("settings.general.speech.title"),
        move || match (prefs.recognizer(), chosen(desk)) {
            (None, _) => tr("settings.general.speech.about"),
            (Some(_), None) => tr("app.dictation.not_connected"),
            (Some(_), Some(one)) => about(&one, &prefs.recognizer_computer()),
        },
        pick(
            PickStyle::Standard,
            l("settings.general.speech.title"),
            all,
            move || prefs.recognizer().map(|key| key.to_string()).unwrap_or_default().into(),
            || false,
            move |key: &SharedString| prefs.set_recognizer(RecognizerKey::from_key(key)),
        ),
        false,
    )
}

/// Any computer that has the chosen recognizer, then each of those by name.
fn computers(desk: Desk) -> Vec<Pick> {
    let one = |key: String, name: SharedString| Pick { key: key.into(), name, about: SharedString::default() };
    let mut all = vec![one(String::new(), tr("settings.general.speech.any_computer"))];
    if let Some(chosen) = chosen(desk) {
        all.extend(chosen.computers().filter_map(|host| Some(one(host.stable_host_id()?.0, host.computer_name()))));
    }
    let named = desk.prefs().recognizer_computer();
    if all.iter().all(|pick| pick.key.as_str() != named) {
        let known = desk.hosts().into_iter().find(|host| host.is_known_as(&named));
        let name = known.map_or_else(|| named.clone().into(), |host| host.computer_name());
        all.push(one(named, tr_args("settings.general.editor.not_found_name", &[("name", &name)])));
    }
    all
}

fn computer_row(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    setting(
        Tr("settings.general.speech.computer"),
        "",
        pick(
            PickStyle::Standard,
            l("settings.general.speech.computer"),
            move || computers(desk),
            move || prefs.recognizer_computer().into(),
            || false,
            move |id: &SharedString| prefs.set_recognizer_computer(id),
        ),
        false,
    )
}

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use icebow_proto::HostSettings;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    #[component]
    fn SpeechSettings() -> impl IntoElement {
        let folder = std::env::temp_dir().join(format!("icebow-speech-settings-{}", std::process::id()));
        let names = ["Desk", "Studio", "Laptop"];
        let homes = names.map(|name| folder.join(name));
        for (home, name) in homes.iter().zip(names) {
            std::fs::create_dir_all(home).unwrap();
            if name != "Desk" {
                let paired = serde_json::json!({ "host": format!("id-of-{name}"), "reach": [] });
                std::fs::write(home.join("host.json"), paired.to_string()).unwrap();
            }
        }
        let desk = Desk::test_with_homes(&homes);
        for (host, name) in desk.hosts().into_iter().zip(names) {
            let plugin = serde_json::json!({
                "id": "ears", "name": "Ears", "version": "0.1.0", "enabled": true, "source": { "kind": "custom" },
                "recognizers": [
                    { "id": "sharp", "name": "Sharp ears", "languages": ["en", "ja", "pt"], "online": name == "Laptop" },
                ],
            });
            host.hear_for_test(Update::Link(Link::Connected));
            host.hear_for_test(Update::Host(name.into()));
            host.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: name.into(),
                plugins: vec![serde_json::from_value(plugin).unwrap()],
                ..HostSettings::default()
            })));
        }
        cleanup(move || drop(std::fs::remove_dir_all(&folder)));
        let kept = move || desk.prefs().recognizer().map_or("none".into(), |key| SharedString::from(key.to_string()));
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(move || view().size_full().p_4().child(text(kept)).child(choices(desk)))
    }

    #[test]
    fn many_languages_are_counted() {
        let tags = ["en", "de", "it", "nl", "pl"].map(str::to_owned);
        assert_eq!(languages(&tags[..2]).as_deref(), Some("English, de"));
        assert_eq!(languages(&tags).as_deref(), Some("5 languages"));
        assert_eq!(languages(&[]), None);
    }

    #[test]
    fn a_plugins_recognizer_is_chosen_knowing_where_it_runs_and_whether_it_is_online() {
        let mut config = EngineConfig::new(Root::of::<SpeechSettings>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:none").unwrap();
        app.press("text:This device's own").unwrap();
        app.press("text:Sharp ears").unwrap();
        app.wait_for("text:ears:sharp").unwrap();
        let about = |app: &Headless, says: &str| {
            let shown = app.screen().texts().join("\n");
            assert!(shown.contains(says), "{shown}");
        };
        // It may go to the one that can use the internet, whichever that is.
        about(&app, "Can send sound over the internet");
        about(&app, "English, 日本語, pt");
        app.press("text:Any that has it").unwrap();
        app.press("text:Studio").unwrap();
        app.wait_for_gone("text:Any that has it", std::time::Duration::from_secs(2)).unwrap();
        about(&app, "On Studio");
    }
}
