use nsh_core::prelude::SharedString;
use tern_client::{By, Step};
use tern_proto::{HandedFile, PlanItem, SessionSummary, Task, TaskState};

pub(crate) fn live(task: &Task) -> bool {
    matches!(task.state, TaskState::Running | TaskState::Paused)
}

pub(crate) fn in_background(session: &SessionSummary) -> usize {
    session.tasks.iter().filter(|task| live(task)).count()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    pub text: SharedString,
    pub about: Option<SharedString>,
    pub from: Option<SharedString>,
    pub pictures: Vec<Picture>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picture {
    pub name: SharedString,
    pub address: SharedString,
}

pub(crate) fn is_picture(name: &str) -> bool {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
    matches!(ending.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Attached {
    pub from: String,
    pub files: Vec<HandedFile>,
}

impl Attached {
    fn pictures<'a>(&self, files: impl IntoIterator<Item = &'a HandedFile>) -> Vec<Picture> {
        files
            .into_iter()
            .filter(|file| file.place.is_empty() && is_picture(&file.name))
            .map(|file| Picture {
                name: file.name.clone().into(),
                address: tern_client::address(&self.from, file).into(),
            })
            .collect()
    }

    fn first_pictures(&self, steps: &[Step]) -> Vec<Picture> {
        let later = |file: &&HandedFile| steps.iter().any(|step| step.files.contains(file));
        self.pictures(self.files.iter().filter(|file| !later(file)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    Step { text: SharedString, times: u32 },
    Moment(SharedString),
    Note(SharedString),
    Picture(Picture),
    Plan(Vec<PlanItem>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stands {
    Live,
    Done,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Work {
    pub entries: Vec<Entry>,
    pub from_ms: u64,
    pub to_ms: u64,
    pub stands: Stands,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visual {
    pub title: SharedString,
    pub svg: SharedString,
}

impl Visual {
    pub(crate) fn proportion(&self) -> Option<f32> {
        let at = self.svg.find("viewBox=")?;
        let rest = &self.svg[at + "viewBox=".len()..];
        let quote = rest.chars().next().filter(|quote| *quote == '"' || *quote == '\'')?;
        let rest = &rest[1..];
        let numbers: Vec<f32> = rest[..rest.find(quote)?]
            .split(|letter: char| letter.is_whitespace() || letter == ',')
            .filter_map(|number| number.parse().ok())
            .collect();
        let (wide, tall) = (*numbers.get(2)?, *numbers.get(3)?);
        (wide > 0.0 && tall > 0.0).then(|| wide / tall)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    Said(Said),
    Work(Work),
    Answer(SharedString),
    Visual(Visual),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Now {
    pub live: bool,
    pub stopped: bool,
    pub begun_ms: u64,
    pub since_ms: u64,
    pub saying: Option<String>,
    pub attached: Option<Attached>,
}

impl Work {
    pub(crate) fn steps(&self) -> u32 {
        self.entries
            .iter()
            .map(|entry| match entry {
                Entry::Step { times, .. } => *times,
                Entry::Moment(_) => 1,
                Entry::Note(_) | Entry::Picture(_) | Entry::Plan(_) => 0,
            })
            .sum()
    }

    pub(crate) fn doing(&self) -> Option<SharedString> {
        if self.stands != Stands::Live {
            return None;
        }
        match self.entries.last()? {
            Entry::Step { text, times: 1 } => Some(text.clone()),
            Entry::Step { text, times } => Some(format!("{text} \u{00d7}{times}").into()),
            Entry::Moment(_) | Entry::Note(_) | Entry::Picture(_) | Entry::Plan(_) => None,
        }
    }

    pub(crate) fn shown(&self, open: bool) -> Vec<(usize, Entry)> {
        let going = usize::from(self.doing().is_some());
        let behind = &self.entries[..self.entries.len() - going];
        let live = self.stands == Stands::Live;
        let kept = |entry: &Entry| match entry {
            Entry::Plan(_) => !live,
            Entry::Note(_) | Entry::Picture(_) => true,
            Entry::Step { .. } | Entry::Moment(_) => open,
        };
        behind.iter().enumerate().filter(|(_, entry)| kept(entry)).map(|(at, entry)| (at, entry.clone())).collect()
    }
}

pub(crate) fn lasted(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

struct Building {
    blocks: Vec<Block>,
    work: Vec<Entry>,
    from_ms: u64,
    last_ms: u64,
}

impl Building {
    fn close(&mut self, at: u64, stands: Stands) {
        if self.work.is_empty() {
            return;
        }
        let entries = std::mem::take(&mut self.work);
        self.blocks.push(Block::Work(Work { entries, from_ms: self.from_ms, to_ms: at, stands }));
    }

    fn mark(&mut self, at: u64) {
        if at > 0 {
            self.from_ms = at;
            self.last_ms = at;
        }
    }

    fn plan(&mut self, items: &[PlanItem]) {
        let before = self.work.iter_mut().find(|entry| matches!(entry, Entry::Plan(_)));
        match before {
            Some(entry) => *entry = Entry::Plan(items.to_vec()),
            None if !items.is_empty() => self.work.push(Entry::Plan(items.to_vec())),
            None => {}
        }
    }

    fn step(&mut self, text: &str) {
        if let Some(Entry::Step { text: before, times }) = self.work.last_mut()
            && before == text
        {
            *times += 1;
            return;
        }
        self.work.push(Entry::Step { text: text.to_owned().into(), times: 1 });
    }
}

const FENCE: &str = "```svg";
const MOST_DRAWN: usize = 256 * 1024;

fn drawable(svg: &str) -> bool {
    let begins = svg.starts_with("<svg") || (svg.starts_with("<?xml") && svg.contains("<svg"));
    begins && svg.ends_with("</svg>") && svg.len() <= MOST_DRAWN && !svg.to_lowercase().contains("<script")
}

fn drawn_at(text: &str) -> Option<(usize, &str, usize)> {
    let mut from = 0;
    while let Some(found) = text[from..].find(FENCE) {
        let at = from + found;
        from = at + FENCE.len();
        let opens = at == 0 || text[..at].ends_with('\n');
        let line = text[from..].find('\n')?;
        if !opens || !text[from..from + line].trim().is_empty() {
            continue;
        }
        let body = from + line + 1;
        let close = text[body..].find("\n```")?;
        let svg = text[body..body + close].trim();
        let after = body + close + "\n```".len();
        let after = text[after..].find('\n').map_or(text.len(), |line| after + line + 1);
        if drawable(svg) {
            return Some((at, svg, after));
        }
    }
    None
}

fn answered(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some((at, svg, after)) = drawn_at(rest) {
        let before = rest[..at].trim();
        if !before.is_empty() {
            blocks.push(Block::Answer(before.to_owned().into()));
        }
        blocks.push(Block::Visual(Visual { title: SharedString::default(), svg: svg.to_owned().into() }));
        rest = &rest[after..];
    }
    let rest = rest.trim();
    if !rest.is_empty() || blocks.is_empty() {
        blocks.push(Block::Answer(rest.to_owned().into()));
    }
    blocks
}

pub(crate) fn build(steps: &[Step], now: Now, first: Option<Said>) -> Vec<Block> {
    let attached = now.attached.as_ref();
    let first = first.map(|first| Said {
        pictures: attached.map(|attached| attached.first_pictures(steps)).unwrap_or_default(),
        ..first
    });
    let mut built =
        Building { blocks: first.map(Block::Said).into_iter().collect(), work: Vec::new(), from_ms: 0, last_ms: 0 };
    built.mark(now.begun_ms);
    for step in steps {
        if step.at > 0 {
            built.last_ms = step.at;
        }
        match step.by {
            By::Person => {
                built.close(step.at, Stands::Done);
                let (about, from) = (step.about.clone().map(Into::into), step.from.clone().map(Into::into));
                let pictures = attached.map(|attached| attached.pictures(&step.files)).unwrap_or_default();
                built.blocks.push(Block::Said(Said { text: step.text.clone().into(), about, from, pictures }));
                built.mark(step.at);
            }
            By::Answer => {
                built.close(step.at, Stands::Done);
                built.blocks.extend(answered(&step.text));
                built.mark(step.at);
            }
            By::Visual => {
                built.close(step.at, Stands::Done);
                let svg = step.drawn.clone().unwrap_or_default().into();
                built.blocks.push(Block::Visual(Visual { title: step.text.clone().into(), svg }));
                built.mark(step.at);
            }
            By::Agent => built.step(&step.text),
            By::Moment => built.work.push(Entry::Moment(step.text.clone().into())),
            By::Plan => built.plan(&step.plan),
            By::Picture => {
                let shown = attached.map(|attached| attached.pictures(&step.files)).unwrap_or_default();
                built.work.extend(shown.into_iter().map(Entry::Picture));
            }
            By::AgentSaid => built.work.push(Entry::Note(step.text.clone().into())),
        }
    }
    if now.live {
        if let Some(saying) = now.saying.filter(|saying| !saying.trim().is_empty()) {
            built.work.push(Entry::Note(saying.into()));
        }
        let from_ms = if built.from_ms > 0 { built.from_ms.max(now.since_ms) } else { now.since_ms };
        let entries = std::mem::take(&mut built.work);
        built.blocks.push(Block::Work(Work { entries, from_ms, to_ms: 0, stands: Stands::Live }));
    } else {
        let stands = if now.stopped { Stands::Stopped } else { Stands::Done };
        let at = built.last_ms;
        built.close(at, stands);
    }
    built.blocks
}

#[cfg(test)]
mod tests {
    use tern_proto::PlanState;

    use super::*;

    fn step(by: By, text: &str, at: u64) -> Step {
        Step { text: text.into(), by, about: None, from: None, drawn: None, files: Vec::new(), plan: Vec::new(), at }
    }

    #[test]
    fn a_visual_keeps_the_proportion_its_view_box_gives() {
        let drawn = |svg: &str| Visual { title: "Flow".into(), svg: svg.to_owned().into() };
        assert_eq!(drawn(r#"<svg viewBox="0 0 640 320"></svg>"#).proportion(), Some(2.0));
        assert_eq!(drawn("<svg viewBox='0,0,300,300'></svg>").proportion(), Some(1.0));
        assert_eq!(drawn(r#"<svg width="10"></svg>"#).proportion(), None);
    }

    #[test]
    fn a_visual_drawn_in_a_turn_sits_between_the_work_before_and_after_it() {
        let visual = Step { drawn: Some("<svg></svg>".into()), ..step(By::Visual, "How it flows", 20) };
        let steps = [step(By::Agent, "Read main.rs", 10), visual, step(By::Agent, "Run tests", 30)];
        let blocks = build(&steps, Now::default(), first());
        let shapes: Vec<&str> = blocks
            .iter()
            .map(|block| match block {
                Block::Said(_) => "said",
                Block::Work(_) => "work",
                Block::Answer(_) => "answer",
                Block::Visual(_) => "visual",
            })
            .collect();
        assert_eq!(shapes, ["said", "work", "visual", "work"]);
    }

    #[test]
    fn an_svg_an_answer_writes_out_shows_as_a_picture_between_its_words() {
        let svg = "<svg viewBox=\"0 0 20 10\"><rect width=\"20\" height=\"10\"/></svg>";
        let text = format!("Here is the flow:\n\n```svg\n{svg}\n```\n\nIt starts on the phone.");
        let blocks = answered(&text);
        assert_eq!(
            blocks,
            [
                Block::Answer("Here is the flow:".into()),
                Block::Visual(Visual { title: SharedString::default(), svg: svg.into() }),
                Block::Answer("It starts on the phone.".into()),
            ]
        );
    }

    #[test]
    fn what_is_not_a_whole_safe_svg_stays_as_written() {
        let code = "```rust\nfn main() {}\n```";
        assert_eq!(answered(code), [Block::Answer(code.into())]);
        let scripted = "```svg\n<svg><script>alert(1)</script></svg>\n```";
        assert_eq!(answered(scripted), [Block::Answer(scripted.into())]);
        let unfinished = "```svg\n<svg viewBox=\"0 0 1 1\">\n```";
        assert_eq!(answered(unfinished), [Block::Answer(unfinished.into())]);
        let inline = "Use ```svg``` fences.";
        assert_eq!(answered(inline), [Block::Answer(inline.into())]);
    }

    fn first() -> Option<Said> {
        Some(Said { text: "Fix the tides".into(), about: None, from: None, pictures: Vec::new() })
    }

    #[test]
    fn each_turn_is_what_was_said_its_work_folded_and_its_answer() {
        let steps = [
            step(By::Agent, "Read tides.csv", 2_000),
            step(By::AgentSaid, "The Tuesday time is wrong.", 3_000),
            step(By::Agent, "Edit tides.csv", 4_000),
            step(By::Answer, "Fixed Tuesday.", 65_000),
            step(By::Person, "Now Wednesday", 70_000),
            step(By::Agent, "Edit tides.csv", 71_000),
            step(By::Answer, "Added Wednesday.", 80_000),
        ];
        let blocks = build(&steps, Now { begun_ms: 1_000, ..Now::default() }, first());
        let kinds: Vec<&str> = blocks
            .iter()
            .map(|block| match block {
                Block::Said(_) => "said",
                Block::Work(_) => "work",
                Block::Answer(_) => "answer",
                Block::Visual(_) => "visual",
            })
            .collect();
        assert_eq!(kinds, ["said", "work", "answer", "said", "work", "answer"]);
        let Block::Work(work) = &blocks[1] else { panic!("work") };
        assert_eq!((work.steps(), work.stands, work.to_ms - work.from_ms), (2, Stands::Done, 64_000));
        assert_eq!(work.shown(false), [(1, Entry::Note("The Tuesday time is wrong.".into()))]);
        let Block::Work(second) = &blocks[4] else { panic!("work") };
        assert_eq!(second.to_ms - second.from_ms, 10_000);
    }

    #[test]
    fn a_step_done_again_and_again_is_one_line_that_counts() {
        let read = |at| step(By::Agent, "Read design-guides.md", at);
        let steps = [read(1), read(2), read(3), step(By::Agent, "Edit along.rs", 4), read(5)];
        let blocks = build(&steps, Now::default(), None);
        let Block::Work(work) = &blocks[0] else { panic!("work") };
        assert_eq!(work.entries.len(), 3);
        assert_eq!(work.entries[0], Entry::Step { text: "Read design-guides.md".into(), times: 3 });
        assert_eq!(work.steps(), 5);
    }

    #[test]
    fn a_running_turn_ends_in_live_work_that_thinks_until_it_does_something() {
        let now = |since_ms| Now { live: true, since_ms, begun_ms: 1_000, ..Now::default() };
        let blocks = build(&[], now(1_000), first());
        let Block::Work(thinking) = &blocks[1] else { panic!("live work") };
        assert_eq!((thinking.stands, thinking.doing(), thinking.from_ms), (Stands::Live, None, 1_000));
        let steps = [step(By::Agent, "Read tides.csv", 2_000), step(By::Agent, "Read tides.csv", 3_000)];
        let saying = Now { saying: Some("Looking at Tuesday".into()), ..now(1_000) };
        let blocks = build(&steps, saying, first());
        let Block::Work(live) = &blocks[1] else { panic!("live work") };
        assert_eq!(live.doing(), None, "the agent is writing");
        assert_eq!(live.shown(false), [(1, Entry::Note("Looking at Tuesday".into()))]);
        let blocks = build(&steps, now(1_000), first());
        let Block::Work(live) = &blocks[1] else { panic!("live work") };
        assert_eq!(live.doing().as_deref(), Some("Read tides.csv \u{00d7}2"));
    }

    #[test]
    fn work_after_a_message_mid_turn_is_timed_from_that_message_and_work_cut_short_is_stopped() {
        let mut heads_up = step(By::Person, "Heads-up from w3", 30_000);
        heads_up.from = Some("\u{201c}Paste files\u{201d} on The Mac".into());
        let steps = [step(By::Agent, "Build", 5_000), heads_up, step(By::Agent, "Read message", 31_000)];
        let live = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, None);
        let Block::Said(said) = &live[1] else { panic!("said") };
        assert!(said.from.is_some());
        let Block::Work(after) = &live[2] else { panic!("work") };
        assert_eq!(after.from_ms, 30_000);
        let stopped = build(&steps, Now { stopped: true, begun_ms: 1_000, ..Now::default() }, None);
        let Block::Work(cut) = &stopped[2] else { panic!("work") };
        assert_eq!((cut.stands, cut.to_ms - cut.from_ms), (Stands::Stopped, 1_000));
    }

    fn entry(text: &str) -> Entry {
        Entry::Step { text: text.to_owned().into(), times: 1 }
    }

    fn note(text: &str) -> Entry {
        Entry::Note(text.to_owned().into())
    }

    #[test]
    fn the_step_under_way_is_not_also_in_the_open_list() {
        let work = |entries: Vec<Entry>| Work { entries, from_ms: 0, to_ms: 0, stands: Stands::Live };
        let running = work(vec![entry("Read"), note("Now the tests."), entry("Run the tests")]);
        assert_eq!(running.shown(true), [(0, entry("Read")), (1, note("Now the tests."))]);
        let thinking = work(vec![entry("Read"), note("Now the tests.")]);
        assert_eq!(thinking.shown(true), [(0, entry("Read")), (1, note("Now the tests."))]);
        let done = Work { stands: Stands::Done, ..running };
        assert_eq!(done.doing(), None);
        assert_eq!(done.shown(true).len(), 3, "a finished turn opens on every step it took");
    }

    #[test]
    fn what_the_agent_said_stays_in_sight_where_it_was_said_and_only_steps_fold() {
        let entries = vec![note("Resolved."), entry("Read"), note("Passes."), entry("Run")];
        for stands in [Stands::Live, Stands::Done, Stands::Stopped] {
            let work = Work { entries: entries.clone(), from_ms: 0, to_ms: 0, stands };
            assert_eq!(work.shown(false), [(0, note("Resolved.")), (2, note("Passes."))], "{stands:?}");
        }
    }

    #[test]
    fn a_moment_like_an_attachment_is_a_step_taken_not_one_under_way() {
        let attached = step(By::Moment, "Attached tide.png", 2_000);
        let blocks = build(&[step(By::Agent, "Read tides.csv", 1_000), attached], live(), first());
        let Block::Work(work) = &blocks[1] else { panic!("live work") };
        assert_eq!(work.doing(), None, "the agent is thinking");
        assert_eq!(work.steps(), 2);
        assert_eq!(work.shown(true).last(), Some(&(1, Entry::Moment("Attached tide.png".into()))));
    }

    #[test]
    fn a_picture_the_agent_looked_at_stays_in_sight_once_its_address_is_known() {
        let shot = HandedFile { name: "gallery.png".into(), bytes: 1, at: "shown".into(), place: String::new() };
        let looked = Step { files: vec![shot], ..step(By::Picture, "gallery.png", 2_000) };
        let steps = [step(By::Agent, "Read gallery.png", 1_000), looked];
        let unknown = build(&steps, Now::default(), first());
        let Block::Work(work) = &unknown[1] else { panic!("work") };
        assert_eq!(work.entries.len(), 1, "no address yet, so nothing to show");
        let attached = Attached { from: "http://h/".into(), files: Vec::new() };
        let known = build(&steps, Now { attached: Some(attached), ..Now::default() }, first());
        let Block::Work(work) = &known[1] else { panic!("work") };
        let picture = Picture { name: "gallery.png".into(), address: "http://h/shown%2Fgallery.png".into() };
        assert_eq!(work.shown(false), [(1, Entry::Picture(picture))]);
        assert_eq!(work.steps(), 1);
    }

    #[test]
    fn a_plan_is_one_card_in_its_turn_that_changes_in_place_and_waits_for_the_turn_to_end() {
        let item = |text: &str, state| PlanItem { text: text.into(), state };
        let planned = |states: [PlanState; 2]| Step {
            plan: vec![item("Rename the field", states[0]), item("Run the tests", states[1])],
            ..step(By::Plan, "", 1_000)
        };
        let steps = [
            planned([PlanState::Going, PlanState::Waiting]),
            step(By::Agent, "Rename the field", 2_000),
            planned([PlanState::Done, PlanState::Going]),
            step(By::Agent, "Run the tests", 3_000),
        ];
        let blocks = build(&steps, live(), first());
        let Block::Work(going) = &blocks[1] else { panic!("live work") };
        assert_eq!(going.shown(true).iter().filter(|(_, entry)| matches!(entry, Entry::Plan(_))).count(), 0);
        let blocks = build(&steps, Now::default(), first());
        let Block::Work(done) = &blocks[1] else { panic!("work") };
        let plan = vec![item("Rename the field", PlanState::Done), item("Run the tests", PlanState::Going)];
        assert_eq!(done.shown(false), [(0, Entry::Plan(plan))]);
        assert_eq!(done.steps(), 2);
    }

    fn live() -> Now {
        Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }
    }

    #[test]
    fn each_message_shows_the_pictures_sent_with_it_and_the_first_the_rest() {
        let file =
            |name: &str, at: &str| HandedFile { name: name.into(), bytes: 1, at: at.into(), place: String::new() };
        let (tide, notes, moon) = (file("tide.png", "a1"), file("notes.txt", "a1"), file("moon.jpg", "b2"));
        let later = Step { files: vec![moon.clone()], ..step(By::Person, "And this", 20) };
        let attached = Attached { from: "http://h/".into(), files: vec![tide, notes, moon] };
        let blocks = build(&[later], Now { attached: Some(attached), ..Now::default() }, first());
        let shown: Vec<Vec<String>> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Said(said) => Some(said.pictures.iter().map(|picture| picture.address.to_string()).collect()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, [vec!["http://h/a1%2Ftide.png".to_owned()], vec!["http://h/b2%2Fmoon.jpg".to_owned()]]);
    }

    #[test]
    fn a_time_lasted_reads_in_seconds_then_minutes_then_hours() {
        assert_eq!(lasted(12_400), "12s");
        assert_eq!(lasted(192_000), "3m 12s");
        assert_eq!(lasted(3_900_000), "1h 5m");
    }
}
