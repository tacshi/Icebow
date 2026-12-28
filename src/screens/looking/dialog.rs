//! How touches and the floating controls behave while a system dialog fills the picture: taps land
//! where the finger does, and what was chosen for the rest of the screen comes back with it.

use icebow_proto::{Area, Prompt};
use nsh_core::{prelude::*, time::unix_ms};

use crate::{looking::Looking, ui::ScreenInputMode};

/// How long a dialog must have been in view before a tap can answer it, so that a tap meant for
/// what it covered does not.
const SETTLE_MS: f64 = 400.0;

/// The dialog shown close up, and what the person chose for it alone.
#[derive(Clone, Copy, PartialEq)]
struct Shown {
    view: Option<Area>,
    mode: ScreenInputMode,
    /// Whether the person showed or hid the floating controls over this dialog.
    hud: Option<bool>,
}

impl Shown {
    fn new(view: Option<Area>) -> Self {
        Self { view, mode: ScreenInputMode::Direct, hud: None }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Dialog {
    /// The dialog on the screen, close up or not.
    asked: Stored<Option<Prompt>>,
    shown: Signal<Option<Shown>>,
    taps_from_ms: Stored<f64>,
}

impl Dialog {
    pub(super) fn new() -> Self {
        Self { asked: stored(None), shown: signal(None), taps_from_ms: stored(0.0) }
    }

    /// Takes in the newest picture. Says whether a dialog came, went, or took the place of another,
    /// so that nothing held or armed for what was there before carries over.
    pub(super) fn follow(self, looking: &Looking) -> bool {
        let asked = looking.dialog();
        let before = self.asked.replace(asked);
        let same = match (before, asked) {
            (Some(before), Some(asked)) => asked.continues(&before),
            (before, asked) => before == asked,
        };
        let was = self.shown.get_untracked();
        let kept = was.filter(|_| same);
        let shown = match looking.close_up() {
            Some(view) => Some(kept.map_or_else(|| Shown::new(Some(view)), |kept| Shown { view: Some(view), ..kept })),
            // Zooming in on the dialog leaves its close-up, but not the dialog.
            None => was.filter(|_| looking.asks_here()).map(|_| kept.unwrap_or_else(|| Shown::new(None))),
        };
        // Taps wait from the first sight of a dialog, and again whenever it moves under the finger.
        let moved = shown.and_then(|shown| shown.view) != was.and_then(|was| was.view);
        if before != asked || moved {
            self.taps_from_ms.replace(unix_ms() + if asked.is_some() { SETTLE_MS } else { 0.0 });
        }
        if shown != was {
            self.shown.set(shown);
        }
        !same
    }

    /// When a touch must have begun, at the earliest, to press anything.
    pub(super) fn taps_from_ms(self) -> f64 {
        self.taps_from_ms.get()
    }

    pub(super) fn is_shown(self) -> bool {
        self.shown.get().is_some()
    }

    pub(super) fn mode(self) -> Option<ScreenInputMode> {
        self.shown.get().map(|shown| shown.mode)
    }

    /// Sets the mode for this dialog only, if one is shown.
    pub(super) fn choose_mode(self, mode: ScreenInputMode) -> bool {
        self.change(|shown| shown.mode = mode)
    }

    /// Whether the floating controls show over the dialog, if one is shown.
    pub(super) fn hud(self, otherwise: impl FnOnce() -> bool) -> Option<bool> {
        self.shown.get().map(|shown| shown.hud.unwrap_or_else(otherwise))
    }

    /// Shows or hides the floating controls over this dialog only, if one is shown.
    pub(super) fn choose_hud(self, hud: bool) -> bool {
        self.change(|shown| shown.hud = Some(hud))
    }

    fn change(self, change: impl FnOnce(&mut Shown)) -> bool {
        let Some(mut shown) = self.shown.get_untracked() else { return false };
        change(&mut shown);
        self.shown.set(Some(shown));
        true
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Bytes, Display, Picture};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    fn looking(dialog: Option<Prompt>, close_up: bool) -> Looking {
        let whole = Area { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0 };
        let mut looking = Looking::default();
        looking.shown(Picture {
            displays: vec![Display { width: 1920.0, height: 1080.0, main: true }],
            view: dialog.filter(|_| close_up).map_or(whole, |dialog| dialog.area),
            jpeg: Bytes(vec![0xff, 0xd8]),
            width: 1600,
            height: 900,
            prompt: dialog,
            ..Default::default()
        });
        looking
    }

    fn run(root: Root) {
        let mut app = Headless::start(EngineConfig::new(root)).unwrap();
        app.wait_for("text:followed").unwrap();
    }

    fn followed() -> impl IntoElement {
        crate::app_window().id("dialog").open(true).content(|| text("followed"))
    }

    const FIRST: Prompt =
        Prompt { display: 0, area: Area { x: 700.0, y: 300.0, width: 500.0, height: 400.0 }, window: Some(1) };
    const DIRECT: Option<ScreenInputMode> = Some(ScreenInputMode::Direct);
    const TRACKPAD: Option<ScreenInputMode> = Some(ScreenInputMode::Trackpad);

    impl Dialog {
        /// Takes in `looking`, and says whether taps wait anew because of it.
        fn waits_after(self, looking: &Looking) -> bool {
            self.taps_from_ms.replace(0.0);
            self.follow(looking);
            self.taps_from_ms() > unix_ms()
        }
    }

    #[test]
    fn taps_wait_from_the_first_sight_of_a_dialog_and_whenever_it_moves() {
        #[component]
        fn Bench() -> impl IntoElement {
            let dialog = Dialog::new();
            assert!(!dialog.waits_after(&looking(None, false)));
            assert!(dialog.waits_after(&looking(Some(FIRST), false)), "seen on the whole screen");
            assert_eq!(dialog.mode(), None);
            assert!(!dialog.waits_after(&looking(Some(FIRST), false)));
            assert!(dialog.waits_after(&looking(Some(FIRST), true)), "then close up");
            assert!(!dialog.waits_after(&looking(Some(FIRST), true)));
            let moved = Prompt { area: Area { x: 600.0, ..FIRST.area }, ..FIRST };
            assert!(dialog.waits_after(&looking(Some(moved), true)));
            assert!(!dialog.waits_after(&looking(None, false)), "gone, and taps work at once");
            assert!(dialog.taps_from_ms() > 0.0, "but a touch from before does not press what it covered");

            let mut whole = looking(Some(FIRST), false);
            whole.choose_whole(true);
            assert!(dialog.waits_after(&whole), "on the whole screen by choice");
            followed()
        }
        run(Root::of::<Bench>());
    }

    #[test]
    fn choices_over_a_dialog_last_as_long_as_it_does_and_another_starts_afresh() {
        #[component]
        fn Bench() -> impl IntoElement {
            let dialog = Dialog::new();
            assert!(!dialog.choose_mode(ScreenInputMode::Trackpad) && !dialog.choose_hud(true));
            assert!(dialog.follow(&looking(Some(FIRST), true)));
            assert_eq!((dialog.mode(), dialog.hud(|| false)), (DIRECT, Some(false)));
            let choose = || assert!(dialog.choose_mode(ScreenInputMode::Trackpad) && dialog.choose_hud(true));
            choose();

            // It grows, and is zoomed in on, and is still the same dialog.
            let grown = Prompt { area: Area { height: 600.0, ..FIRST.area }, ..FIRST };
            assert!(!dialog.follow(&looking(Some(grown), true)));
            let mut zoomed = looking(Some(grown), true);
            zoomed.set_zoom(crate::looking::ZoomView::clamped(2.0, 0.5, 0.5), 0.0);
            assert!(!dialog.follow(&zoomed));
            assert_eq!((dialog.mode(), dialog.hud(|| false)), (TRACKPAD, Some(true)));

            // Another just like it, in its very place, is not.
            let second = Prompt { window: Some(2), ..grown };
            assert!(dialog.follow(&looking(Some(second), true)));
            assert_eq!((dialog.mode(), dialog.hud(|| false)), (DIRECT, Some(false)));
            choose();
            zoomed = looking(Some(FIRST), true);
            zoomed.set_zoom(crate::looking::ZoomView::clamped(2.0, 0.5, 0.5), 0.0);
            assert!(dialog.follow(&zoomed));
            assert_eq!(dialog.mode(), DIRECT);

            assert!(dialog.follow(&looking(None, false)));
            assert_eq!((dialog.mode(), dialog.hud(|| true)), (None, None));
            followed()
        }
        run(Root::of::<Bench>());
    }
}
