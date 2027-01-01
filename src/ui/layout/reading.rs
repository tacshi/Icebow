//! Where a conversation is scrolled to, and the ways to go elsewhere in it.

use nsh_core::prelude::*;

use super::follow::Follow;
use crate::ui::motion;

/// How many times the height that shows a way is at most to be scrolled in full.
const NEAR_BY: f32 = 1.5;
/// How much of the height that shows is left of a longer way once it was cut short.
const LAST_STRETCH: f32 = 0.5;
/// How far off still counts as there, as offsets are rounded to the screen's pixels.
const ROUNDED: f32 = 1.0;

/// What shows of a conversation: how far down it is scrolled, how much shows, and how tall all of it is.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    pub at: f32,
    pub height: f32,
    pub all: f32,
}

impl Seen {
    /// How far down it goes.
    pub fn end(&self) -> f32 {
        (self.all - self.height).max(0.0)
    }

    pub fn is_at(&self, at: f32) -> bool {
        (self.at - at).abs() <= ROUNDED
    }
}

/// On the way to a place in the conversation.
struct Trip {
    id: u64,
    to: f32,
    /// Whether it goes down there.
    down: bool,
    arrived: Box<dyn FnOnce()>,
}

/// A conversation being read. It keeps to its end as it grows until the person goes elsewhere in it.
#[derive(Clone, Copy)]
pub struct Reading {
    pub(super) list: ElementRef,
    /// All of what is scrolled.
    body: ElementRef,
    /// How much of the conversation is there to see, less than all of it only as a long way is cut short.
    shade: AnimatedValue,
    owner: Stored<Owner>,
    follow: Stored<Follow>,
    follows: Signal<bool>,
    seen: Signal<Seen>,
    trip: Stored<Option<Trip>>,
    trips: Stored<u64>,
}

impl Reading {
    pub fn new() -> Self {
        Self {
            list: element_ref(),
            body: element_ref(),
            shade: animated_value(1.0),
            owner: stored(Owner::current()),
            follow: stored(Follow::default()),
            follows: signal(true),
            seen: signal(Seen::default()),
            trip: stored(None),
            trips: stored(0),
        }
    }

    pub fn seen(self) -> Seen {
        self.seen.get()
    }

    pub fn try_seen(self) -> Option<Seen> {
        self.seen.try_get()
    }

    /// `scroll` with `body` to read in it, all it scrolls. It stays put as `body` grows while `paused`,
    /// and `on_moved` hears that what shows of it changed.
    pub(crate) fn holds(
        self,
        scroll: Scroll,
        body: View,
        paused: impl Fn() -> bool + Copy + 'static,
        on_moved: impl Fn() + Copy + 'static,
    ) -> Scroll {
        effect(move || {
            let paused = paused();
            self.settle(|follow| follow.set_paused(paused));
        });
        // Layout and scrolling are heard of before that effect runs.
        let settle_now = move |change: fn(&mut Follow) -> bool| {
            let paused = untracked(paused);
            self.settle(|follow| {
                follow.set_paused(paused);
                change(follow)
            })
        };
        let was = std::cell::Cell::new((0.0_f32, 0.0_f32));
        let body = body.element_ref(&self.body).bind_opacity(&self.shade).on_layout(move |bounds: &Bounds<Points>| {
            let (width, height) = (bounds.size.width.0, bounds.size.height.0);
            let (was_wide, was_tall) = was.replace((width, height));
            let resized = |was: f32, now: f32| was > 0.0 && (was - now).abs() > 0.5;
            let keeps_up = settle_now(Follow::layout_changed);
            self.laid_out(Seen { all: height, ..self.seen.get_untracked() }, keeps_up);
            if keeps_up {
                let both = resized(was_wide, width) && resized(was_tall, height);
                self.list.scroll_to_end(both && motion::pane_animating());
            }
            on_moved();
        });
        scroll
            .element_ref(&self.list)
            .event_throttle(50.0)
            .on_layout(move |bounds: &Bounds<Points>| {
                let keeps_up = untracked(|| self.follows()) && !untracked(paused);
                self.laid_out(Seen { height: bounds.size.height.0, ..self.seen.get_untracked() }, keeps_up);
            })
            .on_wheel(move |wheel: &WheelEvent| {
                let down = wheel.delta.points(Points(1.0)).y.0;
                self.taken(|follow| follow.wheel(down));
            })
            .on_scroll_drag_start(move |_: &Point<Points>| self.taken(Follow::drag_started))
            .on_scroll_drag_end(move |_: &Point<Points>| self.settle(Follow::drag_ended))
            .on_momentum_start(move |_: &Point<Points>| self.settle(Follow::momentum_started))
            .on_momentum_end(move |_: &Point<Points>| self.settle(Follow::momentum_ended))
            .on_scroll_end(move |at: &Point<Points>| {
                let catches_up = settle_now(Follow::settled);
                self.rested(at.y.0);
                if catches_up {
                    self.list.scroll_to_end(!reduce_motion());
                }
            })
            .on_scroll(move |moved: &ScrollEvent| {
                let paused = untracked(paused);
                self.settle(|follow| follow.set_paused(paused));
                self.moved(moved);
                on_moved();
            })
            .child(body)
    }

    /// Whether it keeps to its end as it grows.
    pub(crate) fn follows(self) -> bool {
        self.follows.get()
    }

    /// Whether the viewport is genuinely scrolled up away from the end (and not following it).
    /// Returns `false` when the scroll content fits in the viewport or sits near the bottom, even
    /// if follow was released for a no-op reveal.
    pub(crate) fn scrolled_up(self) -> bool {
        !self.follows() && self.seen.with(|s| s.end() - s.at > super::follow::NEAR)
    }

    /// Changes how it follows its end, and says what `change` does.
    fn settle<R>(self, change: impl FnOnce(&mut Follow) -> R) -> R {
        let (told, follows) = self.follow.with(|follow| (change(follow), follow.follows()));
        if self.follows.get_untracked() != follows {
            self.follows.set(follows);
        }
        told
    }

    fn try_settle(self, change: impl FnOnce(&mut Follow)) {
        if let Some(follows) = self.follow.try_with(|follow| {
            change(follow);
            follow.follows()
        }) && untracked(|| self.follows.try_get()) != Some(follows)
        {
            let _ = self.follows.try_set(follows);
        }
    }

    /// The person takes hold of it, wherever it was going.
    fn taken<R>(self, change: impl FnOnce(&mut Follow) -> R) -> R {
        self.trip.replace(None);
        self.settle(change)
    }

    fn moved(self, scrolled: &ScrollEvent) {
        let seen = Seen { at: 0.0, height: scrolled.size.height.0, all: scrolled.content_size.height.0 };
        let at = self.settle(|follow| {
            follow.moved(scrolled.offset.y.0, seen.end());
            follow.at
        });
        self.show(Seen { at, ..seen });
    }

    /// It came to rest `at` points down.
    fn rested(self, at: f32) {
        let seen = self.seen.get_untracked();
        self.show(Seen { at: at.clamp(0.0, seen.end()), ..seen });
    }

    /// It or what it holds is as tall as in `seen` now, and no scroll tells of that. It is about to be
    /// at its end when it `keeps_up` with that.
    fn laid_out(self, seen: Seen, keeps_up: bool) {
        let at = if keeps_up { seen.end() } else { seen.at.min(seen.end()) };
        self.show(Seen { at, ..seen });
    }

    /// `seen` is what shows now. A trip is over once it is there: not every platform tells of the end
    /// of a scroll that no one's hand began. One down to where the conversation ended is over as well
    /// once that grew and was kept up with.
    fn show(self, seen: Seen) {
        if self.seen.get_untracked() != seen {
            self.seen.set(seen);
        }
        let follows = self.follows.get_untracked();
        let there = self
            .trip
            .with(|trip| trip.take_if(|trip| seen.is_at(trip.to) || (follows && trip.down && seen.at > trip.to)));
        if let Some(trip) = there {
            (trip.arrived)();
        }
    }

    /// Steps by `delta` points, as from the keyboard, a remote or a wheel beside it.
    pub fn step(self, delta: f32) {
        let to = self.taken(|follow| {
            follow.step(delta);
            follow.at
        });
        self.list.scroll_to_offset(Points(to), false);
    }

    /// Goes to its end, and follows it from there.
    pub fn to_end(self) {
        self.taken(Follow::resume_following);
        self.list.scroll_to_end(!reduce_motion());
    }

    /// Reveals `target` inside the scroll view while releasing auto-follow so layout passes do not
    /// yank back to the bottom; if the reveal turns out to be a no-op because the viewport stayed
    /// at the bottom, reconciles auto-follow back on so future content still follows cleanly.
    pub(crate) fn reveal_target(self, target: ElementRef, align: ScrollAlignment) {
        let before = self.seen.get_untracked();
        self.taken(Follow::release_follow);
        target.reveal(RevealOptions::default().vertical(align).animated(!reduce_motion()));
        let _ = self.owner.try_with(|owner| {
            owner.run(|| {
                drop(set_timeout(std::time::Duration::from_millis(120), move || {
                    if let Some(now) = untracked(|| self.seen.try_get())
                        && now.is_at(before.at)
                        && now.end() - now.at <= super::follow::NEAR
                    {
                        self.try_settle(Follow::reconcile_at_end);
                    }
                }));
            });
        });
    }

    /// Whether it is still going where [`Self::go_to`] sent it.
    pub fn on_the_way(self) -> bool {
        self.trip.with(|trip| trip.is_some())
    }

    /// Glides to `to` points down and says so with `arrived`, unless the person takes it elsewhere
    /// before. Most of a long way is cut short, out of sight, so that every way takes about as long.
    pub fn go_to(self, to: f32, arrived: impl FnOnce() + 'static) {
        let seen = self.seen.get_untracked();
        let Seen { at, height, .. } = seen;
        let to = to.clamp(0.0, seen.end());
        let stays = !self.on_the_way() && seen.is_at(to);
        self.taken(|follow| follow.go_to(at, to, seen.end()));
        if stays {
            arrived();
            return;
        }
        let id = self.trips.with(|trips| {
            *trips += 1;
            *trips
        });
        self.trip.replace(Some(Trip { id, to, down: to > at, arrived: Box::new(arrived) }));
        let way = to - at;
        if reduce_motion() || way.abs() <= height * NEAR_BY {
            let _ = self.shade.timing(1.0, motion::duration_ms(motion::INSTANT), Easing::EaseOut);
            self.list.scroll_to_offset(Points(to), !reduce_motion());
            return;
        }
        drop(spawn(async move {
            // Another long way took over the shade, and brings it back.
            if !self.shade.timing(0.0, motion::INSTANT, Easing::EaseIn).await {
                return;
            }
            if self.trip.try_with(|trip| trip.as_ref().is_some_and(|trip| trip.id == id)) == Some(true) {
                self.list.scroll_to_offset(Points(to - way.signum() * height * LAST_STRETCH), false);
                self.list.scroll_to_offset(Points(to), true);
            }
            let _ = self.shade.timing(1.0, motion::INSTANT, Easing::EaseOut);
        }));
    }

    /// How far down the conversation `what` begins, `None` while it is not laid out.
    pub async fn depth_of(self, what: ElementRef) -> Option<f32> {
        // Both are asked for at once: the conversation may be scrolling.
        let (body, what) = (self.body.measure(), what.measure());
        let (body, what) = (body.await?, what.await?);
        Some(what.page.y.0 - body.page.y.0)
    }
}
