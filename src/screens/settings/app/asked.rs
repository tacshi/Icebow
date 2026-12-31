//! What agents read and change of this app's own settings. The computer their session is on asks for
//! it, once the person allowed what needs that.

use icebow_ground::IN_BROWSER;
use icebow_proto::{AppAct, SettingChange, SettingGuard, SettingNow, SettingPlace, setting};
use nsh_core::{platform::Os, prelude::*};

use super::super::parts;
use crate::{
    desk::Desk,
    host::Host,
    keybindings::{ActionId, BadgeMode, Binding, Preset, recorded_binding},
    prefs::{
        AppIcon, LatinFont, Palette, RemoteEditor, TextSize, clean_family, custom_ssh_uri, i18n::AppLanguage,
        quota_strip_hideable,
    },
    presence,
    ui::on_a_computer,
    updates::{Stage, updates},
    voice,
};

const LOOKS: [(&str, Appearance); 3] =
    [("system", Appearance::System), ("light", Appearance::Light), ("dark", Appearance::Dark)];

/// Answers what the computers this app is connected to ask of its settings.
pub(crate) fn answer(desk: Desk) {
    effect(move || {
        for host in desk.hosts() {
            for (request, act) in host.take_app_asks() {
                host.answer_app(request, untracked(|| done(desk, host, act)));
            }
        }
    });
}

fn done(desk: Desk, host: Host, act: AppAct) -> Result<Vec<SettingNow>, String> {
    match act {
        AppAct::Look => {}
        AppAct::Change { changes } => {
            for change in &changes {
                set(desk, host.elsewhere(), change)?;
            }
        }
        AppAct::Open { page } => {
            let part = parts(desk).into_iter().find(|part| part.key == page);
            let part = part.ok_or_else(|| format!("Settings has no page {page} on this device."))?;
            desk.request_settings(Some(part.key));
        }
    }
    Ok(settings(desk))
}

/// Each setting this app shows here, as it is now.
fn settings(desk: Desk) -> Vec<SettingNow> {
    let (prefs, keys) = (desk.prefs(), desk.keybindings());
    let one = |key: &str, value: &str| SettingNow { key: key.into(), value: value.into(), ..SettingNow::default() };
    let yes = |key: &str, on: bool| one(key, if on { "true" } else { "false" });
    let among = |key: &str, value: &str, choices: Vec<&str>| SettingNow {
        choices: choices.into_iter().map(str::to_owned).collect(),
        ..one(key, value)
    };
    let look = LOOKS.iter().find(|(_, look)| *look == prefs.look()).map_or("system", |(name, _)| name);
    let fonts = prefs.fonts();
    let mut all = vec![
        one("appearance", look),
        among("palette", prefs.palette().key(), Palette::ALL.map(Palette::key).to_vec()),
        one("text_size", prefs.text_size().key()),
        one("font_latin", fonts.latin.key()),
        one("font_cjk", fonts.cjk.as_deref().unwrap_or("")),
        one("font_mono", fonts.mono.as_deref().unwrap_or("")),
        yes("terminal_cursor_blink", prefs.terminal_cursor_blink()),
        among("language", prefs.language().key(), AppLanguage::ALL.map(AppLanguage::key).to_vec()),
        yes("notifications", prefs.notifications()),
    ];
    if accent_color().is_some() {
        all.push(yes("system_accent", prefs.system_accent()));
    }
    if presence::can_change_icon() {
        all.push(among("icon", prefs.icon().key(), AppIcon::ALL.map(AppIcon::key).to_vec()));
    }
    if quota_strip_hideable() {
        all.push(yes("quota_strip", prefs.quota_strip()));
    }
    if !is_desktop() {
        all.push(yes("terminal_cmd_key", prefs.terminal_cmd_key()));
    }
    if !IN_BROWSER {
        all.push(one("backdrop", if prefs.backdrop().is_some() { "set" } else { "" }));
        if desk.own().is_none() {
            all.push(one("app_proxy", prefs.proxy().mode.as_str()));
        }
    }
    if matches!(os(), Os::MacOs | Os::Windows) {
        all.push(yes("tray", prefs.tray_icon()));
    }
    if os() == Os::MacOs {
        all.push(yes("spell_check", prefs.spell_check()));
    }
    if on_a_computer() {
        let editor = prefs.saved_remote_editor().map_or("", RemoteEditor::key);
        let editors = [""].into_iter().chain(RemoteEditor::ALL.map(RemoteEditor::key)).collect();
        all.push(among("remote_editor", editor, editors));
        all.push(one("remote_editor_name", &prefs.custom_editor_name()));
        all.push(one("remote_editor_uri", &prefs.custom_editor_uri()));
        all.push(one("local_host", if desk.local_host_on() { "on" } else { "off" }));
        all.push(yes("preview_tunnels", prefs.preview_tunnels()));
        for (id, host) in paired(desk) {
            let ssh = prefs.ssh_host(&id).unwrap_or_default();
            all.push(SettingNow { of: host.computer_name().to_string(), ..one(&format!("ssh_host:{id}"), &ssh) });
        }
    }
    if updates().is_some_and(|updates| on_a_computer() && updates.stage() != Stage::NotHere) {
        all.push(yes("updates_auto", prefs.updates_auto()));
    }
    if voice::available() {
        let offered = desk.offered_recognizers();
        let chosen = prefs.recognizer();
        let having = offered.iter().filter(|one| Some(&one.key) == chosen.as_ref()).flat_map(|one| one.computers());
        let ids = having.filter_map(|host| Some(host.stable_host_id()?.0));
        let or_none = |choices: Vec<String>| [String::new()].into_iter().chain(choices).collect();
        all.push(SettingNow {
            choices: or_none(offered.iter().map(|one| one.key.to_string()).collect()),
            ..one("speech_recognizer", &chosen.as_ref().map(ToString::to_string).unwrap_or_default())
        });
        all.push(SettingNow {
            choices: or_none(ids.collect()),
            ..one("speech_computer", &prefs.recognizer_computer())
        });
    }
    all.extend(prefs.pinned().iter().map(|(agent, model)| yes(&format!("pinned-model:{agent}:{model}"), true)));
    if is_desktop() {
        let presets = keys.plugin_presets();
        let presets = ["default"].into_iter().chain(presets.iter().map(|preset| preset.key)).collect();
        all.push(among("shortcut-preset", &keys.effective_preset_key(), presets));
        all.push(one("shortcut-badges", keys.badge_mode().key()));
        all.push(yes("couch_mode", keys.couch_mode()));
        all.push(one("arrival_guard_ms", &keys.arrival_guard_ms().to_string()));
        for action in ActionId::ALL.into_iter().filter(|action| keys.action_visible(*action)) {
            let written = |keys: Vec<Binding>| keys.iter().map(Binding::canonical).collect::<Vec<_>>().join(" ");
            let now = one(&format!("shortcut:{}", action.id()), &written(keys.bindings_for(action)));
            let usual = written(action.defaults(&keys.preset(), os(), &keys.plugin_presets()));
            all.push(SettingNow { of: action.label().to_string(), usual: Some(usual), ..now });
        }
    }
    all
}

/// The computers paired with this device, by id.
fn paired(desk: Desk) -> impl Iterator<Item = (String, Host)> {
    let paired = desk.hosts().into_iter().filter(Host::elsewhere);
    paired.filter_map(|host| Some((host.host_id()?.0, host)))
}

/// Sets what `change` names. `elsewhere` is whether another computer asks for it, which leaves alone
/// what guards the person on this device.
fn set(desk: Desk, elsewhere: bool, change: &SettingChange) -> Result<(), String> {
    let known = setting(&change.key).filter(|(one, _)| one.place == SettingPlace::Device);
    let (one, id) = known.ok_or_else(|| format!("This app has no setting {}.", change.key))?;
    if one.guard_of(id) == SettingGuard::Person || (one.own_screen_of(id) && elsewhere) {
        return Err(format!("{} is changed in Settings on this device itself.", one.name));
    }
    let value = change.value.as_deref().or(one.usual).map(|value| one.clean(value)).transpose()?;
    if one.key == "shortcut:" {
        return set_shortcut(desk, id, value.as_deref());
    }
    let value = value.as_deref().unwrap_or_default();
    let on = value == "true";
    let none_such = || format!("{} cannot be {value}.", one.name);
    let (prefs, keys) = (desk.prefs(), desk.keybindings());
    match one.key {
        "appearance" => {
            let look = LOOKS.iter().find(|(name, _)| *name == value).ok_or_else(none_such)?;
            prefs.set_look(look.1);
        }
        "palette" => prefs.set_palette(Palette::from_key(value).ok_or_else(none_such)?),
        "system_accent" => prefs.set_system_accent(on),
        "icon" => prefs.set_icon(AppIcon::from_key(value).ok_or_else(none_such)?),
        "text_size" => prefs.set_text_size(TextSize::from_key(value).ok_or_else(none_such)?),
        "font_latin" => {
            let mut fonts = prefs.fonts();
            fonts.latin = LatinFont::from_key(value);
            prefs.set_fonts(fonts);
        }
        "font_cjk" => {
            let mut fonts = prefs.fonts();
            fonts.cjk = clean_family(value);
            prefs.set_fonts(fonts);
        }
        "font_mono" => {
            let mut fonts = prefs.fonts();
            fonts.mono = clean_family(value);
            prefs.set_fonts(fonts);
        }
        "terminal_cursor_blink" => prefs.set_terminal_cursor_blink(on),
        "terminal_cmd_key" => prefs.set_terminal_cmd_key(on),
        "quota_strip" => prefs.set_quota_strip(on),
        "language" => prefs.set_language(AppLanguage::from_key(value).ok_or_else(none_such)?),
        "spell_check" => prefs.set_spell_check(on),
        "tray" => prefs.set_tray_icon(on),
        "notifications" => prefs.set_notifications(on),
        "preview_tunnels" => prefs.set_preview_tunnels(on),
        "updates_auto" => updates().ok_or_else(none_such)?.set_automatic(on),
        // Choosing the same again would forget the computer it runs on.
        "speech_recognizer" if prefs.recognizer().is_some_and(|key| key.to_string() == value) => {}
        "speech_recognizer" => {
            let key = desk.offered_recognizers().into_iter().map(|one| one.key).find(|key| key.to_string() == value);
            if key.is_none() && !value.is_empty() {
                return Err(none_such());
            }
            prefs.set_recognizer(key);
        }
        "speech_computer" => {
            let chosen = prefs.recognizer().and_then(|key| desk.offered_recognizer(&key));
            let has_it = chosen.is_some_and(|one| one.computers().any(|host| host.is_known_as(value)));
            if !has_it && !value.is_empty() && value != prefs.recognizer_computer() {
                return Err(format!("No connected computer {value} has the chosen speech recognizer."));
            }
            prefs.set_recognizer_computer(value);
        }
        "remote_editor" => {
            let editor =
                (!value.is_empty()).then(|| RemoteEditor::from_key(value).ok_or_else(none_such)).transpose()?;
            if editor == Some(RemoteEditor::Custom) && !opens_files(&prefs.custom_editor_uri()) {
                return Err("Set remote_editor_uri first: it is what a custom editor opens files with.".to_owned());
            }
            prefs.set_remote_editor(editor);
        }
        "remote_editor_name" => set_custom_editor(desk, value, &prefs.custom_editor_uri()),
        "remote_editor_uri" => {
            let needed = prefs.saved_remote_editor() == Some(RemoteEditor::Custom);
            if !opens_files(value) && (needed || !value.is_empty()) {
                return Err(format!("{} must be an address with {{path}} in it, not {value}.", one.name));
            }
            set_custom_editor(desk, &prefs.custom_editor_name(), value);
        }
        "ssh_host:" => {
            let (id, _) = paired(desk).find(|(of, _)| of == id).ok_or("That computer is not paired with this app.")?;
            prefs.set_ssh_host(&id, value);
        }
        "pinned-model:" => {
            let (agent, model) = id.split_once(':').ok_or("Name a model as <agent>:<model>.")?;
            if prefs.pinned().iter().any(|(of, pinned)| of == agent && pinned == model) != on {
                prefs.toggle_pin(agent, model);
            }
        }
        "shortcut-preset" => {
            let known = value == Preset::Default.key() || keys.plugin_presets().iter().any(|it| it.key == value);
            keys.set_preset(known.then(|| Preset::from_key(value)).ok_or_else(none_such)?);
        }
        "shortcut-badges" => keys.set_badge_mode(BadgeMode::from_key(value).ok_or_else(none_such)?),
        "couch_mode" => keys.set_couch_mode(on),
        "arrival_guard_ms" => keys.set_arrival_guard_ms(value.parse().map_err(|_| none_such())?),
        _ => return Err(format!("{} cannot be changed here. Update Icebow on this device.", one.name)),
    }
    Ok(())
}

fn opens_files(uri: &str) -> bool {
    custom_ssh_uri(uri, "host", "/repo/main.rs", None).is_some()
}

/// Keeps what the custom editor is without choosing it.
fn set_custom_editor(desk: Desk, name: &str, uri: &str) {
    let prefs = desk.prefs();
    let chosen = prefs.saved_remote_editor();
    prefs.set_custom_editor(name, uri);
    prefs.set_remote_editor(chosen);
}

/// Has the keys in `wanted`, with spaces between them, be the shortcuts of the action `id`: with
/// none given, those it starts with.
fn set_shortcut(desk: Desk, id: &str, wanted: Option<&str>) -> Result<(), String> {
    let keys = desk.keybindings();
    let action = ActionId::from_id(id).ok_or_else(|| format!("There is no shortcut called {id}."))?;
    let Some(wanted) = wanted else {
        keys.reset_action(action);
        return Ok(());
    };
    let mut bound: Vec<Binding> = Vec::new();
    for stroke in wanted.split_whitespace() {
        let binding = match Binding::parse(stroke, os()) {
            Some(plugins) if plugins.keystroke(os()).is_none() => plugins,
            _ => recorded_binding(stroke, os()).map_err(|why| format!("{stroke} cannot be a shortcut: {why}"))?,
        };
        if !bound.iter().any(|known| known.same_trigger(&binding, os())) {
            bound.push(binding);
        }
    }
    keys.give_bindings(action, bound).map_err(|(binding, other)| {
        let (stroke, other_id) = (binding.canonical(), other.id());
        format!("{stroke} is the shortcut of {} already. Change shortcut:{other_id} first.", other.label())
    })
}

#[cfg(test)]
mod tests {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
        sync::{Mutex, PoisonError},
    };

    use icebow_proto::{SETTINGS, Setting};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::screens::settings::{PLUGINS, SCHEDULES};

    type Check = (&'static str, fn(Desk));

    /// The check to run on the engine's thread, and how it went.
    static CHECK: Mutex<Option<Check>> = Mutex::new(None);
    static WENT: Mutex<Option<std::thread::Result<()>>> = Mutex::new(None);
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    #[component]
    fn Checks() -> impl IntoElement {
        let (name, check) = CHECK.lock().unwrap().take().unwrap();
        let home = std::env::temp_dir().join(format!("icebow-asked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let desk = Desk::test_first_run(home.clone());
        *WENT.lock().unwrap() = Some(catch_unwind(AssertUnwindSafe(|| untracked(|| check(desk)))));
        let _ = std::fs::remove_dir_all(&home);
        nsh_core::element::desktop::window().id("main").open(true).content(|| text("checked"))
    }

    /// Runs `check` with the desk of a Mac that Icebow is new on.
    fn with_desk(name: &'static str, check: fn(Desk)) {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        *CHECK.lock().unwrap() = Some((name, check));
        let mut config = EngineConfig::new(Root::of::<Checks>());
        config.environment.os = Os::MacOs;
        Headless::start(config).unwrap().wait_for("text:checked").unwrap();
        let went = WENT.lock().unwrap().take().unwrap();
        if let Err(why) = went {
            resume_unwind(why)
        }
    }

    fn to(key: &str, value: &str) -> SettingChange {
        SettingChange { key: key.to_owned(), value: Some(value.to_owned()) }
    }

    fn now(desk: Desk, key: &str) -> String {
        settings(desk).into_iter().find(|one| one.key == key).unwrap_or_else(|| panic!("{key} is told")).value
    }

    #[test]
    fn every_setting_told_is_a_known_one_and_can_be_set_to_what_it_is() {
        with_desk("told", |desk| {
            for told in settings(desk) {
                let (one, id) = setting(&told.key).unwrap_or_else(|| panic!("{} is in the catalog", told.key));
                assert_eq!(one.place, SettingPlace::Device, "{}", told.key);
                if let Some(usual) = told.usual.as_deref().or(one.usual) {
                    assert_eq!(told.value, usual, "{} starts as the catalog says", told.key);
                }
                let again = set(desk, false, &to(&told.key, &told.value));
                assert_eq!(again.is_ok(), one.guard_of(id) != SettingGuard::Person, "{}: {again:?}", told.key);
            }
        });
    }

    #[test]
    fn every_setting_of_an_app_in_the_catalog_is_known_here() {
        with_desk("known", |desk| {
            let theirs = |one: &&Setting| one.place == SettingPlace::Device && one.guard_of("") != SettingGuard::Person;
            for one in SETTINGS.iter().filter(theirs) {
                let key = if one.key.ends_with(':') { format!("{}x:y", one.key) } else { one.key.to_owned() };
                let why = set(desk, false, &SettingChange { key, value: None }).err().unwrap_or_default();
                assert!(!why.contains("Update Icebow"), "{} is not one this app sets", one.key);
            }
        });
    }

    #[test]
    fn every_page_the_catalog_names_is_one_of_settings() {
        with_desk("pages", |desk| {
            // Shown only once a computer has them.
            let later = [PLUGINS, SCHEDULES];
            let pages: Vec<&str> = parts(desk).iter().map(|part| part.key).chain(later).collect();
            for one in SETTINGS {
                assert!(pages.contains(&one.page), "{} is on {}", one.key, one.page);
            }
        });
    }

    #[test]
    fn a_change_is_kept_and_can_be_put_back() {
        with_desk("change", |desk| {
            for (key, value) in [("appearance", "dark"), ("palette", "nord"), ("pinned-model:codex-acp:large", "true")]
            {
                set(desk, false, &to(key, value)).unwrap();
                assert_eq!(now(desk, key), value);
            }
            set(desk, false, &SettingChange { key: "palette".into(), value: None }).unwrap();
            assert_eq!(now(desk, "palette"), "icebow");
            set(desk, false, &to("pinned-model:codex-acp:large", "false")).unwrap();
            assert!(desk.prefs().pinned().is_empty());
            assert!(set(desk, false, &to("palette", "plaid")).is_err());
        });
    }

    #[test]
    fn a_custom_editor_needs_what_opens_it_and_is_not_chosen_by_naming_it() {
        with_desk("editor", |desk| {
            assert!(set(desk, false, &to("remote_editor", "custom")).is_err());
            set(desk, false, &to("remote_editor_uri", "quill://{host}{path}:{line}")).unwrap();
            assert_eq!(now(desk, "remote_editor"), "");
            set(desk, false, &to("remote_editor", "custom")).unwrap();
            assert!(set(desk, false, &to("remote_editor_uri", "")).is_err(), "it is in use");
        });
    }

    #[test]
    fn another_computer_leaves_the_guards_of_this_device_alone() {
        with_desk("guards", |desk| {
            let primary = now(desk, "shortcut:card.primary");
            let guards = [("arrival_guard_ms", "0"), ("couch_mode", "true"), ("shortcut:card.primary", "mod+shift+f9")];
            for (key, value) in guards {
                assert!(set(desk, true, &to(key, value)).is_err(), "{key}");
            }
            assert!(set(desk, true, &to("shortcut-preset", "default")).is_err());
            assert_eq!(now(desk, "arrival_guard_ms"), "300");
            assert_eq!(now(desk, "couch_mode"), "false");
            assert_eq!(now(desk, "shortcut:card.primary"), primary);
            set(desk, true, &to("shortcut:nav.settings", "mod+shift+f9")).unwrap();
            set(desk, false, &to("arrival_guard_ms", "500")).unwrap();
            assert_eq!(now(desk, "arrival_guard_ms"), "500");
            assert!(set(desk, false, &to("local_host", "on")).is_err());
        });
    }

    #[test]
    fn a_shortcut_does_not_take_the_keys_of_another() {
        with_desk("keys", |desk| {
            let usual = now(desk, "shortcut:nav.settings");
            assert!(!usual.is_empty());
            set(desk, false, &to("shortcut:nav.settings", "mod+shift+f9 mod+shift+f10")).unwrap();
            assert_eq!(now(desk, "shortcut:nav.settings"), "mod+shift+f9 mod+shift+f10");
            let why = set(desk, false, &to("shortcut:nav.rex", "mod+shift+f9")).unwrap_err();
            assert!(why.contains("shortcut:nav.settings"), "{why}");
            assert!(set(desk, false, &to("shortcut:nav.rex", "not-a-key")).is_err());
            set(desk, false, &SettingChange { key: "shortcut:nav.settings".into(), value: None }).unwrap();
            assert_eq!(now(desk, "shortcut:nav.settings"), usual);
            set(desk, false, &to("shortcut:nav.settings", "")).unwrap();
            assert_eq!(now(desk, "shortcut:nav.settings"), "");
        });
    }

    #[test]
    fn font_settings_keep_each_other_and_can_be_reset() {
        with_desk("fonts", |desk| {
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("".into(), "".into(), "".into())
            );
            set(desk, false, &to("font_latin", "Inter")).unwrap();
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("Inter".into(), "".into(), "".into())
            );
            set(desk, false, &to("font_cjk", "Songti SC")).unwrap();
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("Inter".into(), "Songti SC".into(), "".into())
            );
            set(desk, false, &to("font_mono", "Menlo")).unwrap();
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("Inter".into(), "Songti SC".into(), "Menlo".into())
            );
            set(desk, false, &to("font_latin", "cjk")).unwrap();
            assert_eq!(desk.prefs().fonts().latin, LatinFont::SameAsCjk);
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("cjk".into(), "Songti SC".into(), "Menlo".into())
            );
            set(desk, false, &SettingChange { key: "font_cjk".into(), value: None }).unwrap();
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("cjk".into(), "".into(), "Menlo".into())
            );
            set(desk, false, &to("font_mono", "")).unwrap();
            assert_eq!(
                (now(desk, "font_latin"), now(desk, "font_cjk"), now(desk, "font_mono")),
                ("cjk".into(), "".into(), "".into())
            );
        });
    }
}
