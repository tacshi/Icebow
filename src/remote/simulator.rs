use std::time::Duration;

use icebow_client::{Asker, Client, Update};
use icebow_proto::{Call, Simulator, SimulatorButton, SimulatorId, SimulatorPicture, Spot, Touch};
use nsh_core::prelude::*;
use serde_json::Value;

use crate::i18n::tr_string;

const AGAIN: Duration = Duration::from_millis(400);
const AGAIN_IDLE_MAX: Duration = Duration::from_millis(2400);
const AFTER: Duration = Duration::from_millis(150);
const HOLD_MS: u32 = 900;
const DRAG_HOLD_MS: u32 = 600;
const DRAG_MOVE_MS: u32 = 600;
const MAX_HOLD_MS: u32 = 10_000;
const MOVED: f64 = 0.02;
const FIRST_WIDTH: u32 = 640;
/// How long the host has to press a button of a simulator, or to take a screenshot of it.
const ANSWERS: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Seen {
    simulator: Option<SimulatorId>,
    size: Option<(f64, f64)>,
    source: SharedString,
    last_hash: Option<u64>,
    unchanged_streak: u8,
    waiting: bool,
    refused: Option<SharedString>,
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

impl Seen {
    /// Applies a newly received frame and returns the adaptive delay until the next capture.
    fn shown(&mut self, picture: SimulatorPicture) -> Duration {
        let hash = fnv1a_hash(&picture.jpeg.0);
        let same_sim = self.simulator.as_ref() == Some(&picture.simulator);
        let unchanged = same_sim && self.last_hash == Some(hash);
        if unchanged {
            self.unchanged_streak = self.unchanged_streak.saturating_add(1);
        } else {
            self.unchanged_streak = 0;
            self.last_hash = Some(hash);
            self.source = format!("data:image/jpeg;base64,{}", picture.jpeg.base64()).into();
            self.size = Some((f64::from(picture.width), f64::from(picture.height)));
            self.simulator = Some(picture.simulator);
        }
        self.waiting = false;
        self.refused = None;
        let shift = self.unchanged_streak.min(3);
        AGAIN.saturating_mul(1u32 << shift).min(AGAIN_IDLE_MAX)
    }

    fn reset_backoff(&mut self) {
        self.unchanged_streak = 0;
    }

    fn asking(&mut self) {
        self.waiting = true;
    }

    fn lost(&mut self) {
        self.waiting = false;
        self.refused = None;
    }

    fn refuse(&mut self, why: SharedString) {
        self.waiting = false;
        self.refused = Some(why);
    }

    fn of(&self, simulator: &SimulatorId) -> bool {
        self.simulator.as_ref() == Some(simulator)
    }
}

pub(crate) fn touch((x, y): (f64, f64), (to_x, to_y): (f64, f64)) -> Option<Touch> {
    let inside = |share: f64| (0.0..=1.0).contains(&share);
    if !inside(x) || !inside(y) {
        return None;
    }
    let at = Spot { x, y };
    match (to_x - x).hypot(to_y - y) < MOVED {
        true => Some(Touch::Tap { at }),
        false => Some(Touch::Swipe { from: at, to: Spot { x: to_x.clamp(0.0, 1.0), y: to_y.clamp(0.0, 1.0) } }),
    }
}

pub(crate) fn hold((x, y): (f64, f64), duration_ms: u32) -> Option<Touch> {
    let inside = |share: f64| (0.0..=1.0).contains(&share);
    if !inside(x) || !inside(y) {
        return None;
    }
    Some(Touch::Hold { at: Spot { x, y }, duration_ms: duration_ms.clamp(HOLD_MS, MAX_HOLD_MS) })
}

pub(crate) fn drag((x, y): (f64, f64), (to_x, to_y): (f64, f64), hold_ms: u32) -> Option<Touch> {
    let inside = |share: f64| (0.0..=1.0).contains(&share);
    if !inside(x) || !inside(y) {
        return None;
    }
    let from = Spot { x, y };
    let to = Spot { x: to_x.clamp(0.0, 1.0), y: to_y.clamp(0.0, 1.0) };
    Some(Touch::Drag { from, to, hold_ms: hold_ms.clamp(DRAG_HOLD_MS, MAX_HOLD_MS) })
}

/// The simulator that started since `was`, the last listed if several did: the one in use is the one
/// just started, so it is shown, whichever was before. None while the first list comes, which shows
/// the first.
fn newest_started(was: &[Simulator], now: &[Simulator]) -> Option<SimulatorId> {
    if was.is_empty() {
        return None;
    }
    now.iter()
        .rev()
        .find(|simulator| !was.iter().any(|old| old.id == simulator.id))
        .map(|simulator| simulator.id.clone())
}

#[derive(Clone, Copy)]
pub(crate) struct Simulators {
    client: Stored<Client>,
    ended: Signal<bool>,
    owner: Owner,
    running: Signal<Vec<Simulator>>,
    chosen: Signal<Option<SimulatorId>>,
    seen: Signal<Seen>,
    /// Whether the host can do more with a simulator than touch it and press Home and Back.
    tools: Signal<bool>,
    /// Whether the host is turning the simulator, or taking a screenshot of it, until it answers.
    busy: Signal<bool>,
    active: Signal<bool>,
    width: Stored<u32>,
    poll_gen: Stored<u64>,
}

impl Simulators {
    pub(crate) fn new(client: Stored<Client>, ended: Signal<bool>, owner: Owner) -> Self {
        Self {
            client,
            ended,
            owner,
            running: signal(Vec::new()),
            chosen: signal(None),
            seen: signal(Seen::default()),
            tools: signal(false),
            busy: signal(false),
            active: signal(false),
            width: stored(FIRST_WIDTH),
            poll_gen: stored(0),
        }
    }

    pub(crate) fn forget(&self) {
        self.active.set(false);
        self.running.set(Vec::new());
        self.chosen.set(None);
        self.seen.set(Seen::default());
        self.tools.set(false);
        self.busy.set(false);
    }

    fn ask(&self, call: Call) -> bool {
        self.client.with(|client| client.ask(call))
    }

    pub(crate) fn hear(&self, update: Update) {
        match update {
            Update::HasSimulatorTools(yes) => self.tools.set(yes),
            Update::Simulators(running) => {
                let before = self.current_untracked().map(|current| current.id);
                if let Some(started) = self.running.with_untracked(|was| newest_started(was, &running)) {
                    self.chosen.set(Some(started));
                }
                self.running.set(running);
                let after = self.current_untracked().map(|current| current.id);
                if after.is_none() {
                    self.active.set(false);
                } else if after != before {
                    self.seen.update(Seen::lost);
                    self.look();
                }
            }
            Update::SimulatorPicture(picture) => {
                let wanted = self.current_untracked().is_some_and(|current| current.id == picture.simulator);
                if wanted && self.active.get_untracked() {
                    let mut delay = AGAIN;
                    self.seen.update(|seen| {
                        delay = seen.shown(*picture);
                    });
                    self.look_in(delay);
                } else if !wanted {
                    self.seen.update(|seen| seen.waiting = false);
                    if self.active.get_untracked() {
                        self.look();
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn connected(&self) {
        self.seen.update(Seen::lost);
        self.look();
    }

    pub(crate) fn refused(&self, why: &str) {
        if self.seen.with_untracked(|seen| seen.waiting) {
            let why = SharedString::from(why.to_owned());
            self.seen.update(|seen| seen.refuse(why));
        }
    }

    fn current_untracked(&self) -> Option<Simulator> {
        untracked(|| self.current())
    }

    /// The simulator shown: the one chosen while it runs, else the first running.
    pub(crate) fn current(&self) -> Option<Simulator> {
        let chosen = self.chosen.get();
        self.running.with(|running| {
            chosen
                .and_then(|chosen| running.iter().find(|simulator| simulator.id == chosen))
                .or_else(|| running.first())
                .cloned()
        })
    }

    pub(crate) fn has_tools(&self) -> bool {
        self.tools.get()
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy.get()
    }

    pub(crate) fn running(&self) -> Vec<Simulator> {
        self.running.get()
    }

    /// Shows `id` instead of the simulator shown now, asking for its picture.
    pub(crate) fn choose(&self, id: SimulatorId) {
        let before = self.current_untracked().map(|current| current.id);
        self.chosen.set(Some(id));
        if self.current_untracked().map(|current| current.id) != before {
            self.seen.update(|seen| {
                seen.lost();
                seen.refused = None;
            });
            self.look();
        }
    }

    pub(crate) fn source(&self) -> SharedString {
        let current = self.current().map(|current| current.id);
        self.seen.with(|seen| match current.is_some_and(|current| seen.of(&current)) {
            true => seen.source.clone(),
            false => SharedString::default(),
        })
    }

    pub(crate) fn size(&self) -> Option<(f64, f64)> {
        let current = self.current().map(|current| current.id);
        self.seen.with(|seen| current.is_some_and(|current| seen.of(&current)).then_some(seen.size).flatten())
    }

    pub(crate) fn refusal(&self) -> Option<SharedString> {
        self.seen.with(|seen| seen.refused.clone())
    }

    pub(crate) fn set_active(&self, active: bool) {
        let was = self.active.get_untracked();
        if active && self.current_untracked().is_none() {
            self.active.set(false);
            return;
        }
        if was != active {
            self.active.set(active);
            if active {
                self.seen.update(Seen::lost);
                self.look();
            }
        }
    }

    pub(crate) fn sharpen(&self, width: u32) {
        self.width.replace(width.max(1));
    }

    pub(crate) fn try_again(&self) {
        self.seen.update(|seen| seen.refused = None);
        self.look();
    }

    pub(crate) fn touched(&self, from: (f64, f64), to: (f64, f64)) {
        let (Some(current), Some(touch)) = (self.current_untracked(), touch(from, to)) else { return };
        if self.ask(Call::TouchSimulator { simulator: current.id, touch }) {
            self.look_soon();
        }
    }

    pub(crate) fn held(&self, at: (f64, f64), duration_ms: u32) {
        let (Some(current), Some(touch)) = (self.current_untracked(), hold(at, duration_ms)) else { return };
        let wait = match touch {
            Touch::Hold { duration_ms, .. } => Duration::from_millis(u64::from(duration_ms)) + AFTER,
            _ => AFTER,
        };
        if self.ask(Call::TouchSimulator { simulator: current.id, touch }) {
            self.seen.update(Seen::reset_backoff);
            self.look_in(wait);
        }
    }

    pub(crate) fn dragged(&self, from: (f64, f64), to: (f64, f64), hold_ms: u32) {
        let (Some(current), Some(touch)) = (self.current_untracked(), drag(from, to, hold_ms)) else { return };
        let wait = match touch {
            Touch::Drag { hold_ms, .. } => Duration::from_millis(u64::from(hold_ms) + u64::from(DRAG_MOVE_MS)) + AFTER,
            _ => AFTER,
        };
        if self.ask(Call::TouchSimulator { simulator: current.id, touch }) {
            self.seen.update(Seen::reset_backoff);
            self.look_in(wait);
        }
    }

    /// Presses `button` of the simulator shown, and gives why it could not be. Asked for on its own,
    /// so a refusal is told and the picture stays.
    pub(crate) async fn press(self, button: SimulatorButton) -> Result<(), String> {
        let Some(current) = self.current_untracked() else { return Ok(()) };
        let call = Call::TouchSimulator { simulator: current.id, touch: Touch::Button { button } };
        let pressed = if button == SimulatorButton::Rotate {
            let Some(turned) = self.alone(call).await else { return Ok(()) };
            turned
        } else {
            self.asker().answer(call, ANSWERS).await
        };
        if self.ended.try_get() == Some(false) {
            self.look_soon();
        }
        pressed.map(drop)
    }

    fn asker(&self) -> Asker {
        self.client.with(|client| client.asker())
    }

    /// Asks for what takes the simulator a while, one at a time: None while the last is under way.
    async fn alone(self, call: Call) -> Option<Result<Value, String>> {
        if self.busy.get_untracked() {
            return None;
        }
        self.busy.set(true);
        let answer = self.asker().answer(call, ANSWERS).await;
        if self.ended.try_get() == Some(false) {
            self.busy.set(false);
        }
        Some(answer)
    }

    /// The name of the simulator shown, and its whole screen as the address of a PNG.
    pub(crate) async fn screenshot(self) -> Result<Option<(String, SharedString)>, String> {
        let Some(current) = self.current_untracked() else { return Ok(None) };
        let Some(answer) = self.alone(Call::ScreenshotSimulator { simulator: current.id }).await else {
            return Ok(None);
        };
        let answer = answer?;
        let png = answer["simulator_screenshot"].as_str().filter(|png| !png.is_empty());
        let png = png.ok_or_else(|| tr_string("app.host.that_picture_could_not_be_saved"))?;
        Ok(Some((current.name, format!("data:image/png;base64,{png}").into())))
    }

    /// Looks again shortly, and often from then on: what is shown is about to change.
    fn look_soon(&self) {
        self.seen.update(Seen::reset_backoff);
        self.look_in(AFTER);
    }

    fn look(&self) {
        if !self.active.get_untracked() || self.ended.get_untracked() {
            return;
        }
        let ready = self.seen.with_untracked(|seen| !seen.waiting && seen.refused.is_none());
        let Some(current) = self.current_untracked().filter(|_| ready) else { return };
        let width = self.width.get();
        if self.ask(Call::LookAtSimulator { simulator: current.id, width }) {
            self.seen.update(Seen::asking);
        }
    }

    fn look_in(&self, wait: Duration) {
        let simulators = *self;
        let gen_id = self.poll_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        self.owner.run(|| {
            drop(spawn(async move {
                timer(wait).await;
                if !simulators.ended.get_untracked() && simulators.poll_gen.try_with(|g| *g) == Some(gen_id) {
                    simulators.look();
                }
            }));
        });
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Bytes, System};

    use super::*;

    fn simulator(serial: &str) -> Simulator {
        Simulator { id: SimulatorId(format!("android:{serial}")), name: serial.into(), system: System::Android }
    }

    fn picture(of: &Simulator) -> SimulatorPicture {
        SimulatorPicture { simulator: of.id.clone(), jpeg: Bytes(vec![0xff, 0xd8]), width: 320, height: 712 }
    }

    #[test]
    fn a_press_that_barely_moves_is_a_tap_and_one_that_moves_is_a_swipe_kept_on_the_screen() {
        assert_eq!(touch((0.5, 0.5), (0.505, 0.51)), Some(Touch::Tap { at: Spot { x: 0.5, y: 0.5 } }));
        let swipe = Touch::Swipe { from: Spot { x: 0.5, y: 0.8 }, to: Spot { x: 0.5, y: 0.0 } };
        assert_eq!(touch((0.5, 0.8), (0.5, -0.3)), Some(swipe));
        assert_eq!(touch((1.2, 0.5), (1.2, 0.5)), None);
        assert_eq!(hold((0.5, 0.25), 500), Some(Touch::Hold { at: Spot { x: 0.5, y: 0.25 }, duration_ms: HOLD_MS }));
        assert_eq!(hold((0.5, 0.25), 1800), Some(Touch::Hold { at: Spot { x: 0.5, y: 0.25 }, duration_ms: 1800 }));
        assert_eq!(hold((-0.1, 0.5), 900), None);
        let dragged =
            Touch::Drag { from: Spot { x: 0.5, y: 0.5 }, to: Spot { x: 1.0, y: 0.25 }, hold_ms: DRAG_HOLD_MS };
        assert_eq!(drag((0.5, 0.5), (1.3, 0.25), 480), Some(dragged));
        let longer = Touch::Drag { from: Spot { x: 0.5, y: 0.5 }, to: Spot { x: 0.2, y: 0.25 }, hold_ms: 1200 };
        assert_eq!(drag((0.5, 0.5), (0.2, 0.25), 1200), Some(longer));
        assert_eq!(drag((-0.1, 0.5), (0.5, 0.5), 600), None);
    }

    #[test]
    fn a_picture_is_kept_with_the_simulator_it_shows_and_the_size_it_has() {
        let (first, second) = (simulator("emulator-5554"), simulator("emulator-5556"));
        let mut seen = Seen::default();
        seen.asking();
        seen.shown(picture(&first));
        assert!(seen.of(&first.id) && !seen.waiting);
        assert!(seen.source.starts_with("data:image/jpeg;base64,/9g"));
        assert_eq!(seen.size, Some((320.0, 712.0)));
        seen.shown(picture(&second));
        assert!(seen.of(&second.id) && !seen.of(&first.id));
    }

    #[test]
    fn the_simulator_just_started_is_shown_but_not_on_the_first_list() {
        let (first, second, third) =
            (simulator("emulator-5554"), simulator("emulator-5556"), simulator("emulator-5558"));
        assert_eq!(newest_started(&[], &[first.clone(), second.clone()]), None);
        assert_eq!(
            newest_started(std::slice::from_ref(&first), &[first.clone(), second.clone()]),
            Some(second.id.clone())
        );
        assert_eq!(newest_started(&[first.clone(), second.clone()], std::slice::from_ref(&second)), None);
        assert_eq!(
            newest_started(std::slice::from_ref(&second), &[first.clone(), second.clone(), third.clone()]),
            Some(third.id)
        );
    }

    #[test]
    fn simulator_polling_backs_off_on_identical_frames_and_resets_on_change() {
        let sim = simulator("emulator-5554");
        let mut seen = Seen::default();
        assert_eq!(seen.shown(picture(&sim)), AGAIN);
        assert_eq!(seen.shown(picture(&sim)), AGAIN * 2);
        assert_eq!(seen.shown(picture(&sim)), AGAIN * 4);
        assert_eq!(seen.shown(picture(&sim)), AGAIN_IDLE_MAX);

        let mut changed = picture(&sim);
        changed.jpeg = Bytes(vec![0xff, 0xd8, 0x01]);
        assert_eq!(seen.shown(changed), AGAIN);
    }
}
