//! Headless UI checks of the schedules a plugin keeps: their marks and switches in the list, their
//! page, and the way from it to the plugin.

use std::time::Duration;

use icebow_client::{Link, Update};
use icebow_proto::{Gate, HostSettings, KeeperState, PluginSummary, Schedule, ScheduleKeeper, When};
use nsh_core::{
    geometry::Points,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::super::{SCHEDULES, body};
use crate::desk::Desk;

const SOON: Duration = Duration::from_secs(3);

fn kept(key: &str, title: &str, state: KeeperState) -> Schedule {
    Schedule {
        id: format!("standup:{key}"),
        title: title.into(),
        text: format!("Write the notes for {title}."),
        when: When::Clock { days: Vec::new(), hour: Some(9), minute: 0, every_hours: None, between: None },
        plugin: Some(ScheduleKeeper {
            plugin: "standup".into(),
            key: key.into(),
            name: "Stand-up".into(),
            state,
            ..ScheduleKeeper::default()
        }),
        ..Schedule::default()
    }
}

fn settings(schedules: Vec<Schedule>) -> Update {
    let plugin: PluginSummary = serde_json::from_value(serde_json::json!({
        "id": "standup",
        "name": "Stand-up",
        "version": "1.0.0",
        "tier": "subprocess",
        "enabled": true,
        "inject": ["schedules"],
        "source": { "kind": "local" },
    }))
    .expect("a plugin as a host tells of it");
    Update::Settings(Box::new(HostSettings {
        name: "RockyMac".into(),
        supports_plugins: true,
        plugins: vec![plugin],
        schedules: Some(schedules),
        ..HostSettings::default()
    }))
}

fn schedules() -> Vec<Schedule> {
    let mut new = kept("weekly", "Weekly recap", KeeperState::On);
    new.paused = true;
    new.plugin.iter_mut().for_each(|keeper| keeper.new = true);
    let watching =
        Schedule { gate: Some(Gate::NewCommits), paused: true, ..kept("watch", "Watch main", KeeperState::On) };
    let own = Schedule { id: "own".into(), title: "My digest".into(), text: "Sum up.".into(), ..Schedule::default() };
    vec![
        kept("daily", "Daily notes", KeeperState::On),
        new,
        watching,
        kept("resting", "Resting", KeeperState::Off),
        kept("left", "Left behind", KeeperState::Gone),
        own,
        Schedule {
            id: "waiting".into(),
            title: "My watch".into(),
            text: "Look at what is new.".into(),
            gate: Some(Gate::NewCommits),
            paused: true,
            ..Schedule::default()
        },
    ]
}

/// Settings on its schedules, going to the part that is opened from there.
fn started() -> Result<Headless, String> {
    #[component]
    fn SchedulesBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!(
                "icebow-settings-kept-schedules-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let home = root.join("mac");
            let _ = std::fs::create_dir_all(&home);
            let desk = Desk::test_with_homes(&[home]);
            let own = desk.current();
            own.hear_for_test(Update::Link(Link::Connected));
            own.hear_for_test(settings(schedules()));
            cleanup(move || {
                own.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            let open = signal(Some(SCHEDULES));
            let aim = signal(None);
            let part = dynamic(move || {
                let part = open.get().unwrap_or(SCHEDULES);
                untracked(|| body(desk, open, part, aim))
            });
            let uninstall = move || {
                let left = schedules().into_iter().filter(|one| one.id != "standup:daily").collect();
                own.hear_for_test(settings(left));
            };
            view()
                .w(px(720.0))
                .p_4()
                .child(nsh_base::button().test_id("bench-drop-daily").on_press(uninstall).child(text("drop")))
                .child(part)
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<SchedulesBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(760.0), Points(1600.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:schedules-list")?;
    Ok(app)
}

#[test]
fn a_plugins_schedules_are_marked_and_held_back_with_their_plugin() -> Result<(), String> {
    let mut app = started()?;
    app.wait_for("label:Open Daily notes, managed by Stand-up")?;
    assert_eq!(app.screen().count("text:Stand-up")?, 5, "each of the plugin's is marked with its name");
    assert_eq!(app.screen().count("text:New")?, 1, "only one not turned on yet is new");
    app.wait_for("label:Edit My digest")?;

    app.wait_for("text:Stand-up is off")?;
    app.wait_for("text:Stand-up was removed")?;
    app.wait_for("text:Choose a project to turn it on")?;
    for (title, turned, started) in [
        ("Daily notes", true, true),
        ("Weekly recap", true, true),
        ("Watch main", false, true),
        ("Resting", false, false),
        ("Left behind", false, false),
        ("My digest", true, true),
        ("My watch", false, true),
    ] {
        let screen = app.screen();
        assert_eq!(screen.enabled(&format!("role:switch[{title}]"))?, turned, "the switch of {title}");
        assert_eq!(screen.enabled(&format!("label:Start now: {title}"))?, started, "starting {title}");
    }
    Ok(())
}

#[test]
fn a_plugins_schedule_opens_on_what_the_person_may_choose() -> Result<(), String> {
    let mut app = started()?;
    app.press("label:Open Daily notes, managed by Stand-up")?;
    app.wait_for("id:schedule-managed")?;
    app.wait_for("text:Write the notes for Daily notes.")?;
    app.wait_for("text:Managed by Stand-up")?;
    app.wait_for("text:No project")?;
    app.wait_for("text:The usual one")?;
    assert_eq!(app.screen().count("id:schedule-text")?, 0, "what it asks is only read");
    assert_eq!(app.screen().count("id:schedule-save")?, 0, "a choice is kept at once");
    assert_eq!(app.screen().count("id:schedule-remove")?, 0, "it goes with its plugin");

    app.press("id:schedule-back")?;
    app.wait_for("id:schedules-list")?;
    app.press("label:Open Left behind, managed by Stand-up")?;
    app.wait_for("id:schedule-remove")?;
    assert_eq!(app.screen().count("id:schedule-open-plugin")?, 0, "there is no plugin left to open");
    app.press("id:schedule-back")?;

    // One that its plugin takes away while it is looked at leaves the list in its place.
    app.press("label:Open Daily notes, managed by Stand-up")?;
    app.wait_for("id:schedule-managed")?;
    app.press("id:bench-drop-daily")?;
    app.wait_for_gone("id:schedule-managed", SOON)?;
    app.wait_for("id:schedules-list")?;
    Ok(())
}

#[test]
fn a_copy_of_a_plugins_schedule_is_written_as_the_persons_own() -> Result<(), String> {
    let mut app = started()?;
    app.press("label:Open Daily notes, managed by Stand-up")?;
    app.wait_for("id:schedule-copy")?;
    app.press("id:schedule-copy")?;
    app.wait_for("id:schedule-save")?;
    assert_eq!(app.screen().input_text("id:schedule-title")?, Some("Daily notes (copy)"));
    assert_eq!(app.screen().input_text("id:schedule-text")?, Some("Write the notes for Daily notes."));
    app.press("text:Cancel")?;
    app.wait_for("id:schedules-list")?;

    // One that watches a project it does not have yet is kept too: off, until it has one.
    app.press("label:Open Watch main, managed by Stand-up")?;
    app.wait_for("id:schedule-copy")?;
    app.press("id:schedule-copy")?;
    app.wait_for("id:schedule-save")?;
    assert!(app.screen().enabled("id:schedule-save")?);
    Ok(())
}

#[test]
fn a_plugins_schedule_leads_to_its_plugin_which_lists_it() -> Result<(), String> {
    let mut app = started()?;
    app.press("label:Open Daily notes, managed by Stand-up")?;
    app.wait_for("id:schedule-open-plugin")?;
    app.press("id:schedule-open-plugin")?;
    app.wait_for("id:settings-plugin-standup")?;
    app.wait_for("id:settings-plugin-remove-standup")?;
    app.wait_for("text:Daily notes \u{00b7} Every day at 09:00")?;
    assert_eq!(app.screen().count("text:/^My digest/")?, 0, "only its own are listed");
    Ok(())
}
