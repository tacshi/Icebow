//! A TV remote and the to-dos above the Line, on the whole screen of sessions: Left opens and closes
//! them, Back closes them, and whatever else has a use for either button keeps it.

use std::sync::atomic::{AtomicUsize, Ordering};

use icebow_client::{By, Link, Update};
use icebow_proto::{
    Call, Choice, ChoiceKind, OptionChoice, Question, Request, SessionId, SessionState, SessionSummary, Todo, TodoState,
};
use nsh_core::{
    geometry::Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use crate::{
    desk::{
        Desk,
        plugins::tv_remote::{RemoteButton, RemoteTrigger, TV_REMOTE_PRESET_KEY, TvRemoteConfig},
    },
    host::take_asked,
    keybindings::{ActionId, Binding, NavMode, Preset},
    screens::{
        sessions::{inbox::gone, sessions, tests::mk_step},
        settings,
    },
    ui::pressable,
};

type Act = Box<dyn Fn()>;

const BUTTONS: [(&str, RemoteTrigger); 3] = [
    ("left", RemoteTrigger::tap(RemoteButton::Left)),
    ("right", RemoteTrigger::tap(RemoteButton::Right)),
    ("back", RemoteTrigger::tap(RemoteButton::Back)),
];
/// More to-dos than show at once, with the one gone on with far down.
const TODOS: usize = 30;
const GOING: usize = 24;

fn todos() -> Vec<Todo> {
    (0..TODOS)
        .map(|at| Todo {
            text: format!("Step {at}"),
            state: match at {
                _ if at < GOING => TodoState::Done,
                GOING => TodoState::Going,
                _ => TodoState::Waiting,
            },
        })
        .collect()
}

fn working() -> SessionSummary {
    let id = SessionId("w-one".into());
    SessionSummary {
        title: "One".into(),
        state: SessionState::Running,
        agent: "claude".into(),
        settled: false,
        ..gone(&id)
    }
}

fn asking(questions: &[&str]) -> SessionSummary {
    let offered = |id: &str, name: &str, kind| Choice { id: id.into(), name: name.into(), kind };
    let option = |name: &str| OptionChoice { value: name.into(), name: name.into(), ..OptionChoice::default() };
    let question = |text: &&str| Question {
        id: (*text).into(),
        text: (*text).into(),
        options: vec![option("Yes"), option("No")],
        ..Question::default()
    };
    let request = Request {
        id: "ask-1".into(),
        title: "Run cargo test".into(),
        what: None,
        choices: if questions.is_empty() {
            vec![offered("once", "Allow", ChoiceKind::AllowOnce), offered("no", "Reject", ChoiceKind::RejectOnce)]
        } else {
            vec![offered("no", "Skip", ChoiceKind::RejectOnce)]
        },
        plan: None,
        questions: questions.iter().map(question).collect(),
        details: Vec::new(),
        errand: None,
        url: None,
    };
    SessionSummary { state: SessionState::Waiting, request: Some(request), ..working() }
}

/// The screen of a session at work on its to-dos, with a TV remote and what comes over it on buttons.
#[component]
fn TodosHarness() -> impl IntoElement {
    nsh_core::element::desktop::window().id("main").open(true).content(|| {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("icebow-remote-todos-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.current());
        let has = move |one: SessionSummary| host.hear_for_test(Update::Sessions(vec![one]));
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::default()));
        has(working());
        let mut listed = mk_step(By::Todos, "", 2);
        listed.todos = todos();
        let steps = vec![mk_step(By::Person, "Go", 1), listed];
        host.hear_for_test(Update::Steps { session: working().id, steps });
        desk.open_on(&host, &working().id);

        let kb = desk.keybindings();
        let remote = desk.plugins().tv_remote();
        remote.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
        kb.set_arrival_guard_ms(0);
        while let Some(step) = untracked(|| settings::welcome_step(desk)) {
            desk.prefs().set_welcomed(step, true);
        }
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&home);
        });

        let chosen = signal(String::new());
        drop(take_asked());
        let notes = move || {
            let choices = take_asked().into_iter().filter_map(|call| match call {
                Call::Choose { choice, .. } => Some(choice),
                _ => None,
            });
            chosen.set(choices.collect::<Vec<_>>().join(", "));
        };
        let does = |id: &str, act: Act| pressable().test_id(id).size(px(8.0)).on_press(act);
        let mut all = view().flex_row();
        for (id, trigger) in BUTTONS {
            let press = move || {
                let _ = remote.handle_trigger(trigger, false);
                notes();
            };
            all = all.child(does(id, Box::new(press)));
        }
        let hold_left = || Binding::plugin(RemoteTrigger::hold(RemoteButton::Left).canonical());
        let acts: [(&str, Act); 14] = [
            ("notes", Box::new(notes)),
            ("no-remote", Box::new(move || kb.set_preset(Preset::Default))),
            ("toggles", Box::new(move || _ = kb.dispatch_action(ActionId::SessionTodos))),
            ("adds-f9", Box::new(move || kb.add_binding(ActionId::SessionTodos, Binding::key("f9"), false))),
            (
                "rebinds",
                Box::new(move || kb.give_bindings(ActionId::SessionTodos, vec![hold_left()]).expect("no one has it")),
            ),
            ("guide", Box::new(move || remote.toggle_hud())),
            ("asks", Box::new(move || has(asking(&[])))),
            ("asks-one", Box::new(move || has(asking(&["Which way?"])))),
            ("asks-two", Box::new(move || has(asking(&["Which way?", "How far?"])))),
            ("session-mode", Box::new(move || kb.nav().set_mode(NavMode::Session))),
            ("navigates", Box::new(move || kb.nav().set_mode(NavMode::Navigate))),
            ("glances", Box::new(move || desk.set_glancing(true))),
            ("glanced", Box::new(move || desk.set_glancing(false))),
            ("commands", Box::new(move || _ = kb.dispatch_action(ActionId::NavPaletteCommands))),
        ];
        for (id, act) in acts {
            all = all.child(does(id, act));
        }
        view()
            .flex_1()
            .child(all)
            .child(text(move || SharedString::from(chosen.get())).test_id("chosen"))
            .child(view().flex_1().child(sessions(desk)))
    })
}

struct Tv(Headless);

impl Tv {
    fn start() -> Result<Self, String> {
        let mut cfg = EngineConfig::new(Root::of::<TodosHarness>());
        cfg.viewport = Size::new(px(1280.0), px(900.0));
        cfg.environment.os = Os::MacOs;
        cfg.environment.idiom = Idiom::Desktop;
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:pinned-todos")?;
        app.settle();
        Ok(Self(app))
    }

    fn press(&mut self, ids: &[&str]) -> Result<(), String> {
        for id in ids {
            self.0.press(&format!("id:{id}"))?;
            self.0.settle();
        }
        Ok(())
    }

    /// Presses `key` of a keyboard, or of a remote that sends what one does.
    fn press_key(&mut self, key: &str) -> Result<(), String> {
        self.0.press_key(key)?;
        self.press(&["notes"])
    }

    fn is_open(&self) -> Result<bool, String> {
        Ok(self.0.screen().count("id:pinned-todos >> text:Step 0")? > 0)
    }

    /// Whether the to-dos name Left as what opens and closes them.
    fn names_left(&self) -> Result<bool, String> {
        Ok(self.0.screen().count("id:pinned-todos >> text:\u{25c0}")? > 0)
    }

    /// Whether the card says that Back turns it down.
    fn rejects_with_back(&self) -> Result<bool, String> {
        Ok(self.0.screen().count("text:/^<$/")? > 0)
    }

    /// What the last button chose on the card.
    fn chosen(&self) -> Result<String, String> {
        Ok(self.0.screen().match_texts("id:chosen")?.concat())
    }
}

#[test]
fn left_opens_and_closes_the_todos_and_back_closes_them() -> Result<(), String> {
    let mut tv = Tv::start()?;
    assert!(tv.names_left()? && !tv.is_open()?);
    tv.press(&["left"])?;
    assert!(tv.names_left()? && tv.is_open()?);
    tv.press(&["left"])?;
    assert!(!tv.is_open()?);

    tv.press(&["left", "back"])?;
    assert!(!tv.is_open()?);
    tv.press(&["back"])?;
    assert!(!tv.is_open()?, "Back never opens them");
    Ok(())
}

#[test]
fn the_todos_open_on_the_one_gone_on_with() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["left"])?;
    let screen = tv.0.screen();
    let across = |selector: &str| -> Result<(f32, f32), String> {
        let at = screen.layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?.bounds;
        Ok((at.origin.y.0, at.origin.y.0 + at.size.height.0))
    };
    let card = across("id:pinned-todos")?;
    let going = across(&format!("id:pinned-todos >> text:Step {GOING}"))?;
    assert!(card.0 < going.0 && going.1 < card.1, "{going:?} is out of sight in {card:?}");
    Ok(())
}

#[test]
fn back_closes_the_todos_before_it_turns_a_card_down() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["asks"])?;
    assert!(tv.rejects_with_back()?);
    tv.press(&["left"])?;
    assert!(tv.names_left()? && tv.is_open()?, "a card that has no use for Left leaves it to them");
    assert!(!tv.rejects_with_back()?, "Back closes them first");
    tv.press(&["back"])?;
    assert!(!tv.is_open()? && tv.rejects_with_back()?);
    assert_eq!(tv.chosen()?, "");
    tv.press(&["back"])?;
    assert_eq!(tv.chosen()?, "no");
    Ok(())
}

#[test]
fn the_keys_that_stand_for_back_close_the_todos_first_too() -> Result<(), String> {
    for key in ["escape", "backspace"] {
        let mut tv = Tv::start()?;
        tv.press(&["left", "asks"])?;
        tv.press_key(key)?;
        assert!(!tv.is_open()?, "{key} left them open");
        assert_eq!(tv.chosen()?, "", "{key} turned the card down");
        tv.press_key(key)?;
        assert_eq!(tv.chosen()?, "no");
    }
    let mut tv = Tv::start()?;
    tv.press(&["no-remote", "toggles"])?;
    tv.press_key("escape")?;
    assert!(tv.is_open()?, "Escape is no Back at a keyboard");
    Ok(())
}

#[test]
fn a_card_keeps_only_the_button_it_shares_with_the_todos() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["adds-f9", "asks-two"])?;
    assert!(!tv.names_left()?);
    assert_eq!(tv.0.screen().count("id:pinned-todos >> text:F9")?, 1);
    tv.press(&["left"])?;
    assert!(!tv.is_open()?);
    tv.press_key("f9")?;
    assert!(tv.is_open()?);
    Ok(())
}

#[test]
fn the_guide_names_the_button_the_todos_have() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["guide"])?;
    assert_eq!(tv.0.screen().count("text:/Feed · \u{25c0} To-dos · /")?, 1);
    tv.press(&["guide", "rebinds", "guide"])?;
    assert_eq!(tv.0.screen().count("text:/Feed · Hold \u{25c0} To-dos · /")?, 1);
    Ok(())
}

#[test]
fn left_is_the_cards_while_it_asks_several_questions() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["asks-two"])?;
    assert!(!tv.names_left()?);
    tv.press(&["left"])?;
    assert!(!tv.is_open()?, "not even on the first of them");
    tv.press(&["right"])?;
    assert!(tv.0.screen().count("text:2/2")? > 0);
    tv.press(&["left"])?;
    assert!(tv.0.screen().count("text:1/2")? > 0 && !tv.is_open()?);

    tv.press(&["asks-one"])?;
    assert!(tv.names_left()?, "one question has no others to go back to");
    tv.press(&["left"])?;
    assert!(tv.is_open()?);
    Ok(())
}

#[test]
fn the_todos_stay_as_they_are_while_the_remote_is_about_something_else() -> Result<(), String> {
    for (over, back_to) in [("navigates", "session-mode"), ("glances", "glanced")] {
        let mut tv = Tv::start()?;
        tv.press(&[over, "left", "left", "left", back_to])?;
        assert!(!tv.is_open()?, "{over}: Left opened them");
    }
    let mut tv = Tv::start()?;
    tv.press(&["left", "commands", "left", "back"])?;
    assert!(tv.is_open()?, "Back closes what lies over them first");
    tv.press(&["back"])?;
    assert!(!tv.is_open()?);
    Ok(())
}
