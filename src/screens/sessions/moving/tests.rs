use icebow_client::{By, Link, Step, Update};
use icebow_proto::{
    AgentOffer, HostId, HostSettings, MoveLook, MoveStage, MoveStop, Project, SessionId, SessionMove, SessionState,
    SessionSummary, SessionTeam,
};
use nsh_core::platform::{Idiom, Os};
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

use super::*;
use crate::{
    screens::{
        sessions::{feed::opened_feed, inbox::gone},
        settings::Opener,
    },
    ui::LineField,
};

const PC: &str = "b";

fn moved(stage: MoveStage) -> SessionMove {
    let (host, computer) = (HostId(PC.repeat(64)), "ROCKYPC".to_owned());
    let (sent, total) = if stage == MoveStage::Sending { (3_500_000, 8_400_000) } else { (0, 0) };
    let why = (stage == MoveStage::Stayed).then(|| "ROCKYPC went offline.".to_owned());
    SessionMove { stage, host, computer, agent: "Claude Code".into(), sent, total, why, at_ms: 1 }
}

fn session(state: SessionState, moving: Option<SessionMove>) -> SessionSummary {
    SessionSummary {
        state,
        title: "Tide charts".into(),
        agent: "Claude Code".into(),
        projects: vec!["tidepool".into()],
        turns: 1,
        moving,
        ..gone(&SessionId("w-tides".into()))
    }
}

fn moment(text: &str) -> Step {
    Step {
        text: text.into(),
        by: By::Moment,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        detail: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        at: 1,
        seq: 1,
        turn: None,
        point: None,
    }
}

/// The Mac with a session mid-turn, beside a PC that has its project, and another agent too.
#[component]
fn MoveHarness() -> impl IntoElement {
    static TURN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let turn = TURN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("icebow-move-{}-{turn}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let homes = [root.join("mac"), root.join("pc"), root.join("attic")];
    for (home, id) in homes[1..].iter().zip([PC, "c"]) {
        std::fs::create_dir_all(home).unwrap();
        let paired = serde_json::json!({ "host": id.repeat(64), "reach": [] });
        std::fs::write(home.join("host.json"), paired.to_string()).unwrap();
    }
    std::fs::create_dir_all(&homes[0]).unwrap();
    icebow_link::device_of(&homes[0]).unwrap();
    std::fs::copy(homes[0].join("device.key"), homes[0].join("host.key")).unwrap();
    let mac_id = icebow_link::own_host(&homes[0]).unwrap();
    let desk = Desk::test_with_homes(&homes);
    let hosts = desk.hosts();
    let (mac, pc, attic) = (hosts[0], hosts[1], hosts[2]);
    let agents = |all: &[(&str, &str)]| {
        let offer = |(id, name): &(&str, &str)| AgentOffer {
            id: (*id).into(),
            name: (*name).into(),
            found: true,
            signed_in: Some(true),
            ..AgentOffer::default()
        };
        Update::Settings(Box::new(HostSettings { agents: all.iter().map(offer).collect(), ..HostSettings::default() }))
    };
    let tidepool: Project =
        serde_json::from_value(serde_json::json!({ "id": "p1", "name": "tidepool", "path": "/code/tidepool" }))
            .unwrap();
    for (host, name) in [(mac, "RockyMac"), (pc, "ROCKYPC")] {
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Host(name.into()));
        host.hear_for_test(Update::MovesSessions(true));
        host.hear_for_test(Update::Projects(vec![tidepool.clone()]));
        host.hear_for_test(agents(&[("claude-agent-acp", "Claude Code"), ("agy", "agy")]));
    }
    attic.hear_for_test(Update::Host("Attic".into()));
    attic.hear_for_test(Update::Link(Link::Unreachable));
    mac.hear_for_test(Update::Sessions(vec![session(SessionState::Running, None)]));
    pc.hear_for_test(Update::Sessions(Vec::new()));
    let id = SessionId("w-tides".into());
    mac.hear_for_test(Update::Steps { session: id.clone(), steps: Vec::new() });
    desk.open_on(&mac, &id);
    let gh = crate::screens::github::Open::new(desk, Opener::new(signal(None)));

    let tells = move |name: &'static str, tell: std::rc::Rc<dyn Fn()>| {
        nsh_base::button().test_id(name).on_press(move || tell()).child(text(name))
    };
    let stage = move |state: SessionState, stage: MoveStage| -> std::rc::Rc<dyn Fn()> {
        std::rc::Rc::new(move || mac.hear_for_test(Update::Sessions(vec![session(state, Some(moved(stage)))])))
    };
    // What either answers as the panel opens.
    let reaches = vec![HostId(PC.repeat(64)), mac_id.clone()];
    effect(move || {
        if desk.moving_open().is_none() || desk.moving().look().is_some() {
            return;
        }
        desk.moving().looked_for_test(MoveLook {
            agent: "claude-agent-acp".into(),
            remembers: true,
            files: 4,
            commits: 2,
            left_out: vec![".env.local".into()],
            stops: vec![MoveStop { name: "npm run dev".into(), port: Some(5173) }],
            reaches: reaches.clone(),
            refused: None,
        });
    });
    let there = {
        let id = id.clone();
        std::rc::Rc::new(move || {
            let came = SessionMove { host: mac_id.clone(), computer: "RockyMac".into(), ..moved(MoveStage::Came) };
            pc.hear_for_test(Update::Sessions(vec![session(SessionState::Done, Some(came))]));
            pc.hear_for_test(Update::Steps { session: id.clone(), steps: vec![moment("Moved here from RockyMac")] });
            mac.hear_for_test(Update::Sessions(vec![session(SessionState::Done, Some(moved(MoveStage::Left)))]));
        })
    };
    // It is there, and the computer with its team's board has not heard so.
    let unheard = move || {
        let why = Some("Attic is offline.".to_owned());
        let left = SessionMove { why, ..moved(MoveStage::Left) };
        mac.hear_for_test(Update::Sessions(vec![session(SessionState::Done, Some(left))]));
    };
    let in_team = move |is_root: bool| -> std::rc::Rc<dyn Fn()> {
        std::rc::Rc::new(move || {
            let team = SessionTeam { is_root, ..SessionTeam::member(SessionId("w-lead".into()), None) };
            let known = SessionSummary { team: Some(team), ..session(SessionState::Done, None) };
            mac.hear_for_test(Update::Sessions(vec![known]));
        })
    };
    let loses_agent = std::rc::Rc::new(move || mac.hear_for_test(agents(&[("agy", "agy")])));
    let clears_copy = std::rc::Rc::new(move || mac.hear_for_test(Update::Sessions(Vec::new())));
    let body = move || {
        let acts = view()
            .flex_row()
            .flex_wrap()
            .child(tells("waits", stage(SessionState::Running, MoveStage::Waits)))
            .child(tells("sending", stage(SessionState::Stopped, MoveStage::Sending)))
            .child(tells("stayed", stage(SessionState::Done, MoveStage::Stayed)))
            .child(tells("there", there.clone()))
            .child(tells("unheard", std::rc::Rc::new(unheard)))
            .child(tells("leads", in_team(true)))
            .child(tells("teammate", in_team(false)))
            .child(tells("loses-agent", loses_agent.clone()))
            .child(tells("clears-copy", clears_copy.clone()));
        let on = move || SharedString::from(format!("On {}", desk.current().computer_name()));
        let all = move || SharedString::from(format!("{} listed", desk.sessions().len()));
        let feed = opened_feed(desk, mac, id.clone(), LineField::default(), gh, false);
        let far = dynamic({
            let id = id.clone();
            move || {
                let id = id.clone();
                (desk.current() == pc)
                    .then(|| untracked(|| opened_feed(desk, pc, id, LineField::default(), gh, false).into_element()))
            }
        });
        let chip = if is_desktop() { computer(desk).into_element() } else { sheet(desk).into_element() };
        let menu = nsh_base::button().test_id("menu").child(text("Menu")).on_press(move || {
            if let Some(action) = untracked(|| bar_action(desk)) {
                (action.press)();
            }
        });
        view()
            .flex_1()
            .child(acts)
            .child(text(on))
            .child(text(all))
            .child(menu)
            .child(feed)
            .child(far)
            .child(waits(desk))
            .child(chip)
    };
    if is_desktop() {
        nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
    } else {
        body().into_element()
    }
}

fn started(os: Os, width: f32) -> Headless {
    let mut config = EngineConfig::new(Root::of::<MoveHarness>());
    config.environment.os = os;
    if os == Os::Ios {
        config.environment.idiom = Idiom::Phone;
    }
    config.viewport = Size::new(Points(width), Points(900.0));
    Headless::start(config).unwrap()
}

#[test]
fn the_panel_says_what_each_computer_has_and_what_comes_along() {
    let here = crate::host::this_computer();
    for (os, width) in [(Os::MacOs, 1100.0), (Os::Ios, 390.0)] {
        let mut app = started(os, width);
        app.wait_for(&format!("text:On {here}")).unwrap();
        app.press(if os == Os::MacOs { "id:computer-chip" } else { "id:menu" }).unwrap();
        app.wait_for("text:Has tidepool and Claude Code").unwrap();
        app.wait_for("text:Offline").unwrap();
        app.wait_for("text:The conversation, 4 changed files and 2 commits come along.").unwrap();
        app.wait_for("text:The dev server on port 5173 stops.").unwrap();
        app.wait_for("text:Keeps everything it knows").unwrap();
        app.wait_for("text:Bring .env.local").unwrap();
        // It is mid-turn, which it finishes unless it is to go now.
        app.wait_for("text:Move to ROCKYPC after this turn").unwrap();
        if os == Os::MacOs {
            app.press("text:Now").unwrap();
            app.wait_for("text:Stops what it is doing and picks it up on ROCKYPC.").unwrap();
            app.wait_for("text:Move to ROCKYPC").unwrap();
        }
    }
}

#[test]
fn a_session_says_that_it_waits_is_on_its_way_stayed_or_is_there() {
    let here = crate::host::this_computer();
    let mut app = started(Os::MacOs, 1100.0);
    app.wait_for("id:computer-chip").unwrap();
    app.press("id:waits").unwrap();
    app.wait_for("text:Moves to ROCKYPC when this turn ends").unwrap();

    app.press("id:sending").unwrap();
    app.wait_for("text:Sending 3.5 of 8.4 MB").unwrap();
    app.wait_for("text:Moving to ROCKYPC").unwrap();
    app.wait_for("id:move-cancel").unwrap();
    assert_eq!(app.screen().count("id:moves-strip").unwrap(), 0);
    assert_eq!(app.screen().count("id:computer-chip").unwrap(), 0, "it cannot be moved elsewhere meanwhile");

    app.press("id:stayed").unwrap();
    app.wait_for("text:It did not move to ROCKYPC").unwrap();
    app.wait_for(&format!("text:The session is still on {here}, just as it was.")).unwrap();
    app.wait_for("text:ROCKYPC went offline.").unwrap();
    app.wait_for("id:computer-chip").unwrap();

    app.press("id:there").unwrap();
    app.wait_for("text:On ROCKYPC").unwrap();
    app.wait_for("text:1 listed").unwrap();
    app.wait_for("text:Moved to ROCKYPC").unwrap();
    app.wait_for(&format!("text:{here} keeps its copy for 7 days, so moving back is quick.")).unwrap();
    app.wait_for("id:move-back").unwrap();

    // The first computer has not got the agent any more: another is chosen first.
    app.press("id:loses-agent").unwrap();
    app.press("id:move-back").unwrap();
    app.wait_for("text:Still has its copy \u{b7} no Claude Code").unwrap();
    app.wait_for("text:Starts from a recap").unwrap();
    // Its copy is gone, and with it the quick way back.
    app.press("id:clears-copy").unwrap();
    let gone = |screen: &nsh_testing::Screen| screen.count("id:move-back") == Ok(0);
    app.wait_until("the way back is gone", std::time::Duration::from_secs(5), gone).unwrap();
    assert_eq!(
        app.screen().count(&format!("text:{here} keeps its copy for 7 days, so moving back is quick.")).unwrap(),
        0
    );
}

#[test]
fn a_teammate_says_where_it_went_that_its_board_has_not_heard_yet_until_it_has() {
    let mut app = started(Os::MacOs, 1100.0);
    app.wait_for("id:computer-chip").unwrap();
    let says = "text:The team\u{2019}s board has not heard of this yet. Icebow keeps telling it.";
    let said = |count: usize, back: usize| {
        move |screen: &nsh_testing::Screen| (screen.count(says), screen.count("id:move-back")) == (Ok(count), Ok(back))
    };
    let soon = std::time::Duration::from_secs(5);
    app.press("id:there").unwrap();
    app.wait_until("its board knows", soon, said(0, 1)).unwrap();
    // Both where it goes on and at the copy it left, and it moves nowhere else meanwhile.
    app.press("id:unheard").unwrap();
    app.wait_until("its board has not heard", soon, said(2, 0)).unwrap();
    app.wait_for("text:Moved to ROCKYPC").unwrap();
    app.press("id:there").unwrap();
    app.wait_until("its board has heard", soon, said(0, 1)).unwrap();
}

#[test]
fn a_teammate_moves_as_any_session_does_and_its_lead_stays() {
    for (os, width) in [(Os::MacOs, 1100.0), (Os::Ios, 390.0)] {
        let desktop = os == Os::MacOs;
        let opens = if desktop { "id:computer-chip" } else { "id:menu" };
        let mut app = started(os, width);
        app.wait_for("text:1 listed").unwrap();
        app.press("id:leads").unwrap();
        if desktop {
            let says = |screen: &nsh_testing::Screen| screen.count("id:computer-chip") == Ok(0);
            app.wait_until("the chip only says where it is", std::time::Duration::from_secs(5), says).unwrap();
        } else {
            app.press(opens).unwrap();
            assert_eq!(app.screen().count("text:Has tidepool and Claude Code").unwrap(), 0);
        }
        app.press("id:teammate").unwrap();
        app.wait_for(opens).unwrap();
        app.press(opens).unwrap();
        app.wait_for("text:Has tidepool and Claude Code").unwrap();
        app.wait_for("text:Move to ROCKYPC").unwrap();
    }
}
