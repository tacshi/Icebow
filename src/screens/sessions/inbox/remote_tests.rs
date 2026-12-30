//! A TV remote on the whole screen of sessions. Hold Back settles the open session or the one
//! highlighted in the list, which says so, and leaves whatever else is going on alone. OK quotes what a
//! sidecar replied beside the session.

use std::{
    collections::HashSet,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use icebow_client::{By, Link, Update};
use icebow_proto::{
    Asker, Call, Choice, ChoiceKind, HostSettings, Request, RexHostStatus, SessionId, SessionSidecar, SessionState,
    SessionSummary, SidecarAccess,
};
use nsh_core::{
    geometry::Size,
    keymap::When,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::{NavKey, gone, next_to_settle};
use crate::{
    desk::{
        Desk,
        plugins::tv_remote::{RemoteButton, RemoteTrigger, TV_REMOTE_PRESET_KEY, TvRemoteConfig},
    },
    host::take_asked,
    keybindings::{ActionId, CardHandlers, CardPriority, NavMode, Preset},
    screens::{
        sessions::{sessions, tests::mk_step},
        settings,
    },
    ui::pressable,
};

type Act = Box<dyn Fn()>;

/// The keys that stand for a button of the remote, which takes the cursor out of nothing.
const OK: &str = "mod+f12";
const BACK: &str = "mod+f11";
const BUTTONS: [(&str, RemoteTrigger); 7] = [
    ("ok", RemoteTrigger::tap(RemoteButton::Ok)),
    ("hold-back", RemoteTrigger::hold(RemoteButton::Back)),
    ("hold-ok", RemoteTrigger::hold(RemoteButton::Ok)),
    ("hold-home", RemoteTrigger::hold(RemoteButton::Home)),
    ("up", RemoteTrigger::tap(RemoteButton::Up)),
    ("down", RemoteTrigger::tap(RemoteButton::Down)),
    ("right", RemoteTrigger::tap(RemoteButton::Right)),
];
const LONG: &str = "a-project-with-a-name-far-too-long-for-the-row-of-any-session";
/// The sessions of the list, top to bottom.
const LISTED: [&str; 4] = ["w-busy", "w-one", "w-two", "w-three"];

fn in_state(id: &str, state: SessionState) -> SessionSummary {
    SessionSummary {
        title: id.into(),
        state,
        agent: "claude".into(),
        settled: false,
        turns: 1,
        ..gone(&SessionId(id.into()))
    }
}

fn done(id: &str) -> SessionSummary {
    in_state(id, SessionState::Done)
}

fn asking() -> SessionSummary {
    let offered = |id: &str, name: &str, kind| Choice { id: id.into(), name: name.into(), kind };
    let request = Request {
        id: "ask-1".into(),
        title: "Run cargo test".into(),
        what: None,
        choices: vec![
            offered("once", "Allow", ChoiceKind::AllowOnce),
            offered("no", "Reject", ChoiceKind::RejectOnce),
            offered("never", "Never allow", ChoiceKind::RejectAlways),
        ],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    };
    SessionSummary { request: Some(request), ..in_state("w-one", SessionState::Waiting) }
}

/// What a sidecar of `w-one` said.
const REPLY: &str = "Two things to fix first";

/// The sidecar of `w-one`, done.
fn beside() -> SessionSummary {
    let role = SessionSidecar {
        parent: SessionId("w-one".into()),
        parent_host: None,
        agent_id: "codex".into(),
        handle: "codex".into(),
        label: "Codex".into(),
        access: SidecarAccess::ReadOnly,
        model: None,
        effort: None,
    };
    SessionSummary { role: Some(role), ..done("w-side") }
}

/// The screen with `w-one` open and done, a TV remote and what happens to the session on buttons, and
/// as text what was asked of the host.
#[component]
fn RemoteListHarness() -> impl IntoElement {
    nsh_core::element::desktop::window().id("main").open(true).content(|| {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("icebow-remote-settle-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.current());
        let has = move |one: SessionSummary| {
            let all = vec![in_state("w-busy", SessionState::Running), one, done("w-two"), done("w-three"), beside()];
            host.hear_for_test(Update::Sessions(all));
        };
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::default()));
        has(done("w-one"));
        for id in LISTED {
            host.hear_for_test(Update::Steps { session: SessionId(id.into()), steps: Vec::new() });
        }
        let said = vec![mk_step(By::Person, "Review it", 1), mk_step(By::Answer, REPLY, 2)];
        host.hear_for_test(Update::Steps { session: beside().id, steps: said });
        desk.open_on(&host, &SessionId("w-one".into()));

        let owner = Owner::current();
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

        let asked = signal(String::new());
        drop(take_asked());
        let notes = move || {
            let one = |call| match call {
                Call::Settle { session } => Some(format!("settle {}", session.0)),
                Call::Pin { session, pinned } => Some(format!("pin {} {pinned}", session.0)),
                Call::Choose { choice, .. } => Some(format!("choose {choice}")),
                Call::Send(saying) => Some(format!("send {} quoting {}", saying.text, saying.about.len())),
                _ => None,
            };
            asked.set(take_asked().into_iter().filter_map(one).collect::<Vec<_>>().join(", "));
        };
        let anywhere = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
        for (key, button) in [(OK, RemoteButton::Ok), (BACK, RemoteButton::Back)] {
            on_key_with(key, anywhere, move |_| {
                let _ = remote.handle_trigger(RemoteTrigger::tap(button), false);
                notes();
            });
        }
        let does = |id: &str, act: Act| pressable().test_id(id).size(px(8.0)).on_press(act);
        let mut all = view().flex_row();
        for (id, trigger) in BUTTONS {
            all = all.child(does(
                id,
                Box::new(move || {
                    let _ = remote.handle_trigger(trigger, false);
                    notes();
                }),
            ));
        }
        let shows = move |priority| {
            let yes = || Some(Rc::new(|| true) as Rc<dyn Fn() -> bool>);
            let handlers = CardHandlers { primary: yes(), reject: yes(), ..CardHandlers::default() };
            owner.run(|| _ = kb.register_card(priority, handlers));
        };
        let helper = || {
            let from = Asker {
                session: SessionId("w-one".into()),
                title: String::new(),
                on: String::new(),
                hops: 1,
                team_root: None,
                team_host: None,
                team_computer: None,
                report: true,
            };
            SessionSummary { from: Some(from), ..done("w-two") }
        };
        let with_helper = move || {
            host.hear_for_test(Update::Sessions(vec![done("w-one"), helper(), done("w-three"), beside()]));
            desk.set_unfolded((host.place().home().clone(), SessionId("w-one".into())), true);
        };
        let rex = move || {
            let rex_hosts = vec![RexHostStatus { id: "rex".into(), enabled: true, ..RexHostStatus::default() }];
            host.hear_for_test(Update::Settings(Box::new(HostSettings { rex_hosts, ..HostSettings::default() })));
        };
        let acts: [(&str, Act); 15] = [
            ("works", Box::new(move || has(in_state("w-one", SessionState::Running)))),
            (
                "stops",
                Box::new(move || {
                    has(SessionSummary { says: "It crashed.".into(), ..in_state("w-one", SessionState::Stopped) });
                }),
            ),
            ("helped", Box::new(with_helper)),
            ("has-rex", Box::new(rex)),
            ("writes", Box::new(move || desk.drafts().draft().set("Half a thought".into()))),
            ("sidecar", Box::new(move || desk.open_sidecar(&host, &beside().id))),
            ("notes", Box::new(notes)),
            ("asks", Box::new(move || has(asking()))),
            ("has-settled", Box::new(move || has(SessionSummary { settled: true, ..done("w-one") }))),
            ("long-name", Box::new(move || has(SessionSummary { projects: vec![LONG.into()], ..done("w-one") }))),
            ("notice", Box::new(move || shows(CardPriority::Notice))),
            ("offer", Box::new(move || shows(CardPriority::Offer))),
            ("predicts", Box::new(move || has(SessionSummary { next: Some("Fix it".into()), ..done("w-one") }))),
            ("glances", Box::new(move || desk.set_glancing(true))),
            ("commands", Box::new(move || _ = kb.dispatch_action(ActionId::NavPaletteCommands))),
        ];
        for (id, act) in acts {
            all = all.child(does(id, act));
        }
        all = all.child(does("stage-mode", Box::new(move || kb.nav().set_mode(NavMode::Stage))));
        view()
            .flex_1()
            .child(all)
            .child(text(move || SharedString::from(asked.get())).test_id("asked"))
            .child(view().flex_1().child(sessions(desk)))
    })
}

struct Tv(Headless);

impl Tv {
    fn start() -> Result<Self, String> {
        let mut cfg = EngineConfig::new(Root::of::<RemoteListHarness>());
        cfg.viewport = Size::new(px(1280.0), px(900.0));
        cfg.environment.os = Os::MacOs;
        cfg.environment.idiom = Idiom::Desktop;
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:session-w-three")?;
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

    fn press_key(&mut self, key: &str) -> Result<(), String> {
        self.0.press_key(key)?;
        self.0.settle();
        Ok(())
    }

    /// What the last button of the remote asked of the host.
    fn asked(&self) -> Result<String, String> {
        Ok(self.0.screen().match_texts("id:asked")?.concat())
    }

    /// The session whose row names the button that settles it.
    fn hinted(&self) -> Result<Option<&'static str>, String> {
        let screen = self.0.screen();
        let Some(hint) = screen.layout("id:session-row-settles-with")? else { return Ok(None) };
        let middle = hint.bounds.origin.y.0 + hint.bounds.size.height.0 / 2.0;
        for id in LISTED {
            let Some(row) = screen.layout(&format!("id:session-{id}"))? else { continue };
            let (top, tall) = (row.bounds.origin.y.0, row.bounds.size.height.0);
            if (top..top + tall).contains(&middle) {
                return Ok(Some(id));
            }
        }
        Err("the hint is on no row".into())
    }

    /// The buttons that carry a badge naming OK.
    fn ok_is_on(&self, id: &str) -> Result<bool, String> {
        Ok(self.0.screen().count(&format!("id:{id} >> text:OK"))? > 0)
    }

    fn strip_says_settle(&self) -> Result<bool, String> {
        Ok(self.0.screen().count("text:/OK Open · Hold < Settle · < Back/")? > 0)
    }
}

#[test]
fn hold_back_settles_the_open_session_whose_row_says_so() -> Result<(), String> {
    let mut tv = Tv::start()?;
    assert_eq!(tv.hinted()?, None, "nothing is said to someone at the keyboard");
    tv.press(&["up"])?;
    assert_eq!(tv.hinted()?, Some("w-one"));
    assert_eq!(tv.0.screen().count("text:/^Hold <$/")?, 1);
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "settle w-one");

    tv.press(&["has-settled"])?;
    assert_eq!(tv.hinted()?, None);
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "", "it is settled already");
    Ok(())
}

#[test]
fn a_long_project_name_gives_way_to_the_hint() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["long-name", "up"])?;
    let across = |selector: &str| -> Result<(f32, f32), String> {
        let at = tv.0.screen().layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?.bounds;
        Ok((at.origin.x.0, at.origin.x.0 + at.size.width.0))
    };
    let (row, hint) = (across("id:session-w-one")?, across("id:session-row-settles-with")?);
    let name = across(&format!("id:session-w-one >> text:{LONG}"))?;
    let button = across("id:session-w-one >> text:/^Hold <$/")?;
    assert!(row.0 < name.0 && name.1 - name.0 >= 28.0, "the name still shows: {name:?} in {row:?}");
    assert!(name.1 <= hint.0 && hint.0 <= button.0, "{name:?} runs into {hint:?}");
    assert!(hint.1 <= row.1, "{hint:?} runs out of {row:?}");
    Ok(())
}

#[test]
fn a_session_at_work_or_out_of_reach_does_not_settle() -> Result<(), String> {
    for when in ["works", "offer", "stage-mode", "glances", "commands"] {
        let mut tv = Tv::start()?;
        tv.press(&["up", when])?;
        assert_eq!(tv.hinted()?, None, "{when}");
        tv.press(&["hold-back"]).map_err(|why| format!("{when}: {why}"))?;
        assert_eq!(tv.asked()?, "", "{when}");
    }
    Ok(())
}

#[test]
fn a_card_that_asks_nothing_leaves_the_session_to_settle() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["notice", "up"])?;
    assert_eq!(tv.hinted()?, Some("w-one"));
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "settle w-one");
    Ok(())
}

#[test]
fn hold_back_still_answers_a_card_that_asks() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["asks"])?;
    tv.0.wait_for("text:Run cargo test")?;
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "choose never");
    Ok(())
}

#[test]
fn a_draft_waiting_in_the_line_keeps_the_session() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["predicts", "right"])?;
    assert_eq!(tv.hinted()?, None);
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "");

    let mut tv = Tv::start()?;
    tv.press(&["writes", "up"])?;
    assert_eq!(tv.hinted()?, None, "also one left there, with the cursor elsewhere");
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "");
    Ok(())
}

#[test]
fn ok_quotes_what_a_sidecar_replied_then_sends_it() -> Result<(), String> {
    const QUOTE: &str = "reply-send-to-main";
    let mut tv = Tv::start()?;
    tv.press(&["sidecar"])?;
    tv.0.wait_for(&format!("id:{QUOTE}"))?;
    assert!(!tv.ok_is_on(QUOTE)?, "nothing is said to someone at the keyboard");
    tv.press(&["up"])?;
    assert!(tv.ok_is_on(QUOTE)?);
    tv.press_key(OK)?;
    assert_eq!(tv.asked()?, "", "it waits for words, or another OK");
    assert!(!tv.ok_is_on(QUOTE)?);
    assert_eq!(tv.hinted()?, None, "a quote waits in the Line");

    tv.press_key(OK)?;
    assert_eq!(tv.asked()?, "send  quoting 1");
    assert!(!tv.ok_is_on(QUOTE)?, "it is not quoted over and over");
    Ok(())
}

#[test]
fn back_takes_a_reply_only_just_quoted_away() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["sidecar", "up"])?;
    tv.press_key(OK)?;
    assert_eq!(tv.hinted()?, None);
    tv.press_key(BACK)?;
    assert_eq!(tv.hinted()?, Some("w-one"), "the Line is empty again");
    tv.press_key(OK)?;
    assert_eq!(tv.asked()?, "", "nothing is left to send");
    Ok(())
}

#[test]
fn a_card_of_the_session_has_ok_before_a_reply_beside_it() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["sidecar", "offer", "up"])?;
    assert!(!tv.ok_is_on("reply-send-to-main")?);
    tv.press(&["ok"])?;
    assert_eq!(tv.hinted()?, None, "the offer still stands");
    Ok(())
}

#[test]
fn the_highlight_moves_on_as_sessions_of_the_list_settle() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["hold-home"])?;
    assert_eq!(tv.hinted()?, Some("w-one"), "it starts at the open session");
    assert!(tv.strip_says_settle()?);
    for (settles, next) in [("w-one", Some("w-two")), ("w-two", Some("w-three"))] {
        tv.press(&["hold-back"])?;
        assert_eq!(tv.asked()?, format!("settle {settles}"));
        assert_eq!(tv.hinted()?, next);
    }

    tv.press(&["hold-ok"])?;
    assert_eq!(tv.asked()?, "pin w-three true", "Hold OK pins, and settles nothing");
    Ok(())
}

#[test]
fn the_list_offers_to_settle_only_what_is_done() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["hold-home", "up"])?;
    assert_eq!(tv.hinted()?, None, "the one above is at work");
    assert!(!tv.strip_says_settle()?);
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "", "nor does the open session settle in its place");
    tv.press(&["down"])?;
    assert_eq!(tv.hinted()?, Some("w-one"));
    Ok(())
}

#[test]
fn from_the_list_no_card_of_the_open_session_is_answered() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["asks", "hold-home"])?;
    assert_eq!(tv.hinted()?, None);
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "", "the one highlighted is the one that asks");
    tv.press(&["down", "down"])?;
    assert_eq!(tv.hinted()?, Some("w-two"), "what the open one asks keeps no other from settling");
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "settle w-two");
    Ok(())
}

#[test]
fn a_stopped_session_settles_though_it_offers_to_go_on() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["stops", "up"])?;
    tv.0.wait_for("id:resume-session")?;
    assert_eq!(tv.hinted()?, Some("w-one"));
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "settle w-one");
    Ok(())
}

#[test]
fn a_started_session_listed_under_another_says_and_settles_the_same() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["helped", "hold-home", "down"])?;
    assert_eq!(tv.hinted()?, Some("w-two"));
    tv.press(&["hold-back"])?;
    assert_eq!(tv.asked()?, "settle w-two");
    Ok(())
}

#[test]
fn what_left_the_list_does_not_settle_from_it() -> Result<(), String> {
    let mut tv = Tv::start()?;
    tv.press(&["has-rex", "hold-home"])?;
    assert_eq!(tv.hinted()?, Some("w-one"));
    tv.press(&["sidebar-tab-rex", "hold-back"])?;
    assert_eq!(tv.asked()?, "");
    Ok(())
}

#[test]
fn the_list_of_commands_settles_the_open_session() -> Result<(), String> {
    let settle = "text:Settle session";
    let mut tv = Tv::start()?;
    tv.press(&["commands"])?;
    tv.0.wait_for("id:palette-input")?;
    tv.0.wait_for(settle)?;
    tv.0.press(settle)?;
    tv.0.settle();
    tv.press(&["up"])?;
    assert_eq!(tv.asked()?, "settle w-one");

    let mut tv = Tv::start()?;
    tv.press(&["hold-home", "down", "commands"])?;
    tv.0.wait_for(settle)?;
    tv.0.press(settle)?;
    tv.0.settle();
    tv.press(&["notes"])?;
    assert_eq!(tv.asked()?, "settle w-two", "on the list, the one highlighted");
    Ok(())
}

#[test]
fn the_highlight_goes_down_past_what_settles_too_or_else_up() {
    let key = |id: &str| NavKey::Session(PathBuf::from("/home"), SessionId(id.into()));
    let items = [NavKey::NewSession, key("lead"), key("helper"), key("next"), key("old")];
    let passed = |ids: &[&str]| ids.iter().map(|id| key(id)).collect::<HashSet<_>>();
    let after = |at: &str, ids: &[&str]| next_to_settle(&items, &key(at), &passed(ids));
    assert_eq!(after("lead", &["lead", "helper", "old"]), Some(key("next")), "past its own");
    assert_eq!(after("next", &["next", "old"]), Some(key("helper")), "up from the last one left");
    assert_eq!(after("lead", &["lead", "helper", "next", "old"]), Some(NavKey::NewSession));
    assert_eq!(after("gone", &[]), None);
}
