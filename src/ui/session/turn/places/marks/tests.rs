use nsh_core::platform::{Idiom, Os};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::*;
use crate::{
    keybindings::{Keybindings, KeybindingsConfig},
    timeline::{Answer, Stands},
    ui::{
        layout::following,
        session::turn::{history, work::tests::work},
    },
};

fn asks(words: &str) -> Block {
    Block::Said(Said { text: words.to_owned().into(), ..Said::default() })
}

fn says(words: &str) -> Block {
    Block::Answer(Answer { text: words.to_owned().into(), reply: None })
}

fn seen(at: f32, end: f32) -> Seen {
    Seen { at, height: 600.0, all: end + 600.0 }
}

#[test]
fn a_message_is_the_one_read_from_where_it_comes_up_to_until_the_next_does() {
    let read = |at, end| being_read([(0, 4.0), (3, 900.0), (7, 1300.0)].into_iter(), seen(at, end));
    assert_eq!(read(0.0, 2000.0), Some(0));
    assert_eq!(read(680.0, 2000.0), Some(0));
    assert_eq!(read(700.0, 2000.0), Some(3), "it came up to a third of the way down");
    assert_eq!(read(1200.0, 2000.0), Some(7));
    assert_eq!(read(1000.0, 1002.0), Some(7), "at the end it is the last, however far down that is");
    assert_eq!(being_read([(4, 900.0)].into_iter(), seen(0.0, 2000.0)), Some(4), "with none above, the first");
    assert_eq!(being_read(std::iter::empty(), seen(0.0, 0.0)), None);
}

#[test]
fn stepping_goes_to_where_the_message_read_begins_before_the_one_before_it() {
    let all: Vec<Mark> = [0, 3, 7].into_iter().map(|place| Mark { place, words: "".into() }).collect();
    let to = |read, later, above| next(&all, read, later, |_| above);
    assert_eq!(to(Some(3), false, true), Some(3), "from further down the answer to it");
    assert_eq!(to(Some(3), false, false), Some(0));
    assert_eq!(to(Some(3), true, true), Some(7));
    assert_eq!(to(Some(0), false, false), None);
    assert_eq!(to(Some(7), true, false), None);
    assert_eq!(to(None, true, false), None);
}

#[test]
fn only_what_the_person_sent_is_marked() {
    let from_agent = Said { text: "Look at this.".into(), from: Some("Codex".into()), ..Said::default() };
    let scheduled = asks("(Icebow Schedule)\nCheck the tides");
    let blocks = [asks("Fix  the\n tides"), says("Done."), Block::Said(from_agent), scheduled, asks("Ship it")];
    let marked: Vec<(usize, SharedString)> =
        sent_in(&blocks).into_iter().map(|mark| (mark.place, mark.words)).collect();
    assert_eq!(marked, [(0, "Fix the tides".into()), (4, "Ship it".into())]);
}

#[test]
fn a_message_without_words_goes_by_what_was_sent() {
    let pending = |name: &str| SentFile::Pending { name: Some(name.to_owned().into()) };
    let files = Said { files: vec![pending("tides.csv"), pending("notes.md")], ..Said::default() };
    assert_eq!(named(&files), "tides.csv, notes.md");
    assert_eq!(named(&Said::default()), "");
    assert!(named(&Said { text: "long ".repeat(500).into(), ..Said::default() }).chars().count() <= BRIEF + 4);
}

#[test]
fn a_preview_tells_of_the_work_and_the_answer_up_to_the_next_message() {
    let blocks = [
        asks("Fix the tides"),
        Block::Work(work(Stands::Done, 1_000, 193_000, 24)),
        says("\n## All **fixed**\n\nThe table was an hour off."),
        asks("Ship it"),
        says("Shipped."),
    ];
    let first = gist(&blocks, 0).expect("a message");
    assert_eq!(first.words, "Fix the tides");
    assert_eq!(first.work.as_deref(), Some("Worked for 3m 12s \u{b7} 24 steps"));
    assert_eq!(first.reply.as_deref(), Some("All fixed"));
    let last = gist(&blocks, 3).expect("a message");
    assert_eq!((last.work, last.reply.as_deref()), (None, Some("Shipped.")));
    let from_agent = Said { text: "Look at this.".into(), from: Some("Codex".into()), ..Said::default() };
    let interrupted = [
        asks("Fix the tides"),
        Block::Work(work(Stands::Done, 1_000, 61_000, 2)),
        Block::Work(work(Stands::Stopped, 61_000, 121_000, 3)),
        Block::Said(from_agent),
        Block::Work(work(Stands::Done, 200_000, 300_000, 9)),
        says("I looked."),
    ];
    let first = gist(&interrupted, 0).expect("a message");
    assert_eq!(first.work.as_deref(), Some("Stopped after 2m 0s \u{b7} 5 steps"), "all of the work for it");
    assert_eq!(first.reply, None, "the answer is to what the agent said");
    assert_eq!(gist(&blocks, 1), None);
    assert_eq!(gist(&blocks, 9), None);
}

/// A conversation of `messages`, each with a long answer.
fn conversation(messages: usize) -> impl IntoElement {
    shown(signal(Rc::new(exchanges(messages))), || false)
}

fn answer(words: &str) -> Block {
    says(&format!("{words}\n\n{}", "Tide.\n\n".repeat(12)))
}

fn exchanges(messages: usize) -> Vec<Block> {
    (0..messages).flat_map(|at| [asks(&format!("Ask {at}")), answer(&format!("Reply {at}"))]).collect()
}

/// The conversation of `blocks`, staying put as it opens while `quoting`. A press of Grow answers it.
fn shown(blocks: Signal<Rc<Vec<Block>>>, quoting: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let kb = Keybindings::in_memory(KeybindingsConfig::default());
    provide_context(kb);
    nsh_core::element::desktop::window().id("main").open(true).content(move || {
        let reading = Reading::new();
        let marks = Marks::provide(reading, move || blocks.get());
        let messages = history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {});
        let feed = following(reading, messages, || Some(1), || false, quoting);
        let pane = view().flex_1().min_h(px(0.0)).relative().child(feed).child(marks.rail(|| false));
        let grow = view().h(px(10.0)).test_id("grow").on_press(move || {
            blocks.update(|blocks| Rc::make_mut(blocks).push(answer("More")));
        });
        view().flex_1().child(kb.keyboard_host()).child(pane).child(grow)
    })
}

#[component]
fn One() -> impl IntoElement {
    conversation(1)
}

#[component]
fn Eight() -> impl IntoElement {
    conversation(8)
}

#[component]
fn Ninety() -> impl IntoElement {
    conversation(90)
}

/// The last was said by another agent, and answered at length.
#[component]
fn AgentLast() -> impl IntoElement {
    let from_agent = Said { text: "Look at this.".into(), from: Some("Codex".into()), ..Said::default() };
    let mut blocks = exchanges(8);
    blocks.extend([Block::Said(from_agent), answer("I looked.")]);
    shown(signal(Rc::new(blocks)), || false)
}

/// The fourth is a file without words.
#[component]
fn OnlyAFile() -> impl IntoElement {
    let mut blocks = exchanges(8);
    let files = vec![SentFile::Pending { name: Some("tides.csv".into()) }];
    blocks[6] = Block::Said(Said { files, ..Said::default() });
    shown(signal(Rc::new(blocks)), || false)
}

/// The last is not answered yet.
#[component]
fn Unanswered() -> impl IntoElement {
    shown(signal(Rc::new(exchanges(8).into_iter().chain([asks("Ask 8")]).collect())), || false)
}

#[component]
fn Quoted() -> impl IntoElement {
    shown(signal(Rc::new(exchanges(8))), || true)
}

fn opened(root: Root, width: f32) -> Result<Headless, String> {
    opened_with(root, width, false)
}

fn opened_with(root: Root, width: f32, less_motion: bool) -> Result<Headless, String> {
    let mut config = EngineConfig::new(root);
    config.environment.reduce_motion = less_motion;
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(width), Points(700.0));
    start(config)
}

fn start(mut config: EngineConfig) -> Result<Headless, String> {
    // It moves only as told, and with what a test waits for: a light that goes out is seen while lit.
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(config).map_err(|error| error.to_string())?;
    app.wait_for("id:feed")?;
    Ok(app)
}

/// How far below the top of the conversation what `selector` names is.
fn below_top(app: &Headless, selector: &str) -> Result<f32, String> {
    let top = |selector: &str| {
        let laid = app.screen().layout(selector)?.ok_or_else(|| format!("no {selector}"))?;
        Ok::<_, String>(laid.bounds.origin.y.0)
    };
    Ok(top(selector)? - top("id:feed")?)
}

/// Has the time it takes to go to a message pass, and checks that `message` came up and is lit.
fn arrives(app: &mut Headless, message: &str) -> Result<(), String> {
    arrives_in(app, message, 900)
}

fn arrives_in(app: &mut Headless, message: &str, ms: u64) -> Result<(), String> {
    app.run_for(Duration::from_millis(ms))?;
    assert_eq!(app.screen().count("id:mark-landed")?, 1, "{message} is lit");
    let down = below_top(app, message)?;
    assert!((BELOW_TOP..BELOW_TOP + 30.0).contains(&down), "{message} is {down} below the top");
    Ok(())
}

const LINE_3: &str = "id:marks >> label:Ask 3";

#[test]
fn pressing_a_line_brings_its_message_up_and_lights_it_once() -> Result<(), String> {
    let mut app = opened(Root::of::<Eight>(), 1200.0)?;
    app.wait_for(LINE_3)?;
    app.pause_clock()?;
    app.press(LINE_3)?;
    arrives(&mut app, "id:feed >> text:Ask 3")?;
    app.run_for(Duration::from_millis(1500))?;
    assert_eq!(app.screen().count("id:mark-landed")?, 0, "it lights up once");
    Ok(())
}

#[test]
fn with_less_motion_a_message_is_there_at_once_and_lit_for_as_long() -> Result<(), String> {
    let mut app = opened_with(Root::of::<Eight>(), 1200.0, true)?;
    app.wait_for(LINE_3)?;
    app.pause_clock()?;
    app.press(LINE_3)?;
    arrives_in(&mut app, "id:feed >> text:Ask 3", 100)?;
    app.run_for(Duration::from_millis(1500))?;
    assert_eq!(app.screen().count("id:mark-landed")?, 0, "it lights up once");
    Ok(())
}

#[test]
fn the_keys_step_through_the_messages() -> Result<(), String> {
    let mut app = opened(Root::of::<Eight>(), 1200.0)?;
    app.wait_for("id:marks")?;
    app.pause_clock()?;
    // The last is in view already as the conversation opens at its end.
    for (keys, message) in [("shift+[", "Ask 6"), ("shift+[", "Ask 5"), ("shift+]", "Ask 6")] {
        app.press_key(keys)?;
        arrives(&mut app, &format!("id:feed >> text:{message}"))?;
        app.run_for(Duration::from_millis(1500))?;
    }
    Ok(())
}

#[test]
fn an_earlier_message_not_shown_yet_is_shown_to_go_to_it() -> Result<(), String> {
    let mut app = opened(Root::of::<Ninety>(), 1200.0)?;
    // The first lines are behind the end of the strip, with the last message read.
    assert_eq!(app.screen().count("id:marks >> label:Ask 2")?, 0);
    app.wait_for("id:marks >> label:Ask 12")?;
    assert_eq!(app.screen().count("id:feed >> text:Ask 12")?, 0);
    app.pause_clock()?;
    app.press("id:marks >> label:Ask 12")?;
    arrives(&mut app, "id:feed >> text:Ask 12")
}

#[test]
fn pointing_at_a_line_shows_what_its_message_was_about() -> Result<(), String> {
    let mut app = opened(Root::of::<Eight>(), 1200.0)?;
    app.wait_for(LINE_3)?;
    app.hover(LINE_3)?;
    app.wait_for("id:mark-preview")?;
    app.wait_for("id:mark-preview >> text:Ask 3")?;
    app.wait_for("id:mark-preview >> text:Reply 3")?;
    app.hover("id:marks >> label:Ask 6")?;
    app.wait_for("id:mark-preview >> text:Ask 6")?;
    app.hover("id:feed >> text:Ask 7")?;
    app.wait_for_gone("id:mark-preview", Duration::from_secs(2))
}

#[test]
fn the_lines_are_in_the_middle_of_the_pane_and_clear_of_the_conversation() -> Result<(), String> {
    for width in [1200.0, 760.0] {
        let mut app = opened(Root::of::<Eight>(), width)?;
        app.wait_for("id:marks")?;
        let bounds = |selector: &str| {
            Ok::<_, String>(app.screen().layout(selector)?.ok_or_else(|| format!("no {selector}"))?.bounds)
        };
        let (lines, feed) = (bounds("id:marks")?, bounds("id:feed")?);
        let middle = |bounds: Bounds<Points>| bounds.origin.y.0 + bounds.size.height.0 / 2.0;
        assert!((middle(lines) - middle(feed)).abs() <= 1.0, "{lines:?} in {feed:?}");
        let words = bounds("id:feed >> text:Reply 7")?;
        assert!(lines.origin.x.0 + lines.size.width.0 <= words.origin.x.0, "{lines:?} over {words:?} at {width}");
    }
    Ok(())
}

#[test]
fn one_message_has_no_lines() -> Result<(), String> {
    let app = opened(Root::of::<One>(), 1200.0)?;
    assert_eq!(app.screen().count("id:marks")?, 0);
    Ok(())
}

/// Whether the line `selector` names is said to be of the message read.
fn is_current(app: &Headless, selector: &str) -> Result<bool, String> {
    Ok(app.screen().accessibility_state(selector)?.current.is_some())
}

#[test]
fn a_message_of_another_agent_is_part_of_what_followed_the_persons() -> Result<(), String> {
    let mut app = opened(Root::of::<AgentLast>(), 1200.0)?;
    app.wait_for("id:marks >> label:Ask 7")?;
    assert!(is_current(&app, "id:marks >> label:Ask 7")?, "it is read on from the last message sent");
    app.pause_clock()?;
    app.press_key("shift+[")?;
    arrives(&mut app, "id:feed >> text:Ask 7")
}

#[test]
fn after_the_last_message_there_is_none_to_go_to() -> Result<(), String> {
    let mut app = opened(Root::of::<Eight>(), 1200.0)?;
    app.wait_for("id:marks")?;
    app.press_key("shift+[")?;
    app.run_for(Duration::from_millis(2500))?;
    app.press("id:marks >> label:Ask 7")?;
    app.run_for(Duration::from_millis(2500))?;
    let before = below_top(&app, "id:feed >> text:Ask 7")?;
    app.press_key("shift+]")?;
    app.run_for(Duration::from_millis(900))?;
    assert_eq!(below_top(&app, "id:feed >> text:Ask 7")?, before);
    Ok(())
}

#[test]
fn what_was_sent_without_words_lights_up_as_well() -> Result<(), String> {
    let mut app = opened(Root::of::<OnlyAFile>(), 1200.0)?;
    app.wait_for("id:marks >> label:tides.csv")?;
    app.pause_clock()?;
    app.press("id:marks >> label:tides.csv")?;
    app.run_for(Duration::from_millis(900))?;
    assert_eq!(app.screen().count("id:mark-landed")?, 1);
    Ok(())
}

#[test]
fn the_last_message_lights_up_also_when_it_is_answered_on_the_way_there() -> Result<(), String> {
    // While most of the way is cut short, and on the rest of it.
    for under_way in [60, 200] {
        let mut app = opened(Root::of::<Unanswered>(), 1200.0)?;
        app.wait_for("id:marks >> label:Ask 1")?;
        app.press("id:marks >> label:Ask 1")?;
        app.run_for(Duration::from_millis(2500))?;
        assert_eq!(app.screen().count("label:Scroll to the latest")?, 1);
        app.pause_clock()?;
        app.press("id:marks >> label:Ask 8")?;
        app.run_for(Duration::from_millis(under_way))?;
        app.press("id:grow")?;
        app.run_for(Duration::from_millis(500))?;
        assert_eq!(app.screen().count("id:mark-landed")?, 1, "answered {under_way} ms after");
        assert_eq!(app.screen().count("label:Scroll to the latest")?, 0, "it follows the answer from there");
    }
    Ok(())
}

#[test]
fn a_conversation_not_scrolled_yet_is_gone_through_all_the_same() -> Result<(), String> {
    let mut app = opened(Root::of::<Quoted>(), 1200.0)?;
    app.wait_for(LINE_3)?;
    assert!(is_current(&app, "id:marks >> label:Ask 0")?, "it opened at its beginning");
    app.pause_clock()?;
    app.press(LINE_3)?;
    arrives(&mut app, "id:feed >> text:Ask 3")
}

#[test]
fn the_keyboard_comes_to_the_line_of_the_message_read_and_goes_on_from_there() -> Result<(), String> {
    let mut app = opened(Root::of::<Eight>(), 1200.0)?;
    app.wait_for("id:marks")?;
    // Backwards, past Grow: forwards the buttons of each message come first, and scroll to it.
    app.press_key("shift+tab")?;
    app.press_key("shift+tab")?;
    app.wait_for("id:mark-preview >> text:Ask 7")?;
    for (key, message) in [("up", "Ask 6"), ("home", "Ask 0"), ("up", "Ask 0"), ("end", "Ask 7"), ("down", "Ask 7")] {
        app.press_key(key)?;
        app.wait_for(&format!("id:mark-preview >> text:{message}"))?;
    }
    app.press_key("home")?;
    app.press_key("down")?;
    app.wait_for("id:mark-preview >> text:Ask 1")?;
    app.pause_clock()?;
    app.press_key("enter")?;
    arrives(&mut app, "id:feed >> text:Ask 1")
}

#[test]
fn there_are_no_lines_where_only_a_finger_could_press_them() -> Result<(), String> {
    let mut config = EngineConfig::new(Root::of::<Eight>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Pad;
    config.viewport = Size::new(Points(1180.0), Points(820.0));
    let app = start(config)?;
    assert_eq!(app.screen().count("id:marks")?, 0);
    Ok(())
}
