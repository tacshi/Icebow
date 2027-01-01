//! Whether a conversation keeps to its end as it grows, or stays where the person is reading.

/// How near the end counts as there, for someone scrolling down to it.
pub(super) const NEAR: f32 = 40.0;

/// Where a conversation is scrolled to, and whether it follows its end. It follows until the person
/// scrolls up by any means, and again once they come back down to the end.
#[derive(Debug, Default)]
pub(super) struct Follow {
    /// The offset last seen (clamped to `[0, end]`), the unclamped offset, and the furthest it goes.
    pub at: f32,
    raw_at: f32,
    end: f32,
    /// A finger is on it, or it coasts from one: nothing else may move it.
    held: bool,
    /// The conversation grew while `held`, so catch up once the scroll settles.
    behind: bool,
    /// Programmatically scrolling back to the end (after tapping Latest or sending): ignore stale
    /// throttled upward offsets until it arrives or the person intervenes.
    seeking: bool,
    /// Quoting is open or quote chips are staged in the composer: never auto-scroll underneath
    /// the person until they send or tap Latest.
    paused: bool,
    away: bool,
}

impl Follow {
    pub fn follows(&self) -> bool {
        !self.away
    }

    /// Whether to go to the end now that the conversation has grown.
    pub fn keeps_up(&self) -> bool {
        !self.away && !self.held && !self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused && !self.paused {
            self.behind = false;
            self.seeking = false;
        }
        self.paused = paused;
    }

    pub fn resume_following(&mut self) {
        self.away = false;
        self.held = false;
        self.behind = false;
        self.seeking = self.end - self.at > NEAR;
    }

    /// Stops auto-following the end (e.g., when programmatically jumping to an earlier post) so
    /// subsequent layout passes do not yank the viewport back to the bottom.
    pub fn release_follow(&mut self) {
        self.away = true;
        self.held = false;
        self.behind = false;
        self.seeking = false;
    }

    /// Re-attaches auto-following when an external reveal turned out to be a no-op because the
    /// viewport is still sitting at the end.
    pub fn reconcile_at_end(&mut self) {
        if !self.paused && !self.held && self.end - self.at <= NEAR {
            self.away = false;
            self.behind = false;
            self.seeking = false;
        }
    }

    /// Goes from `at` to `to` of `end`, where the person asked to read: what comes in below leaves it
    /// there, unless it came down to the end.
    pub fn go_to(&mut self, at: f32, to: f32, end: f32) {
        self.away = to < at - 1.0 || end - to > NEAR;
        self.held = false;
        self.behind = false;
        self.seeking = false;
    }

    pub fn drag_started(&mut self) {
        self.held = true;
        self.seeking = false;
    }

    pub fn drag_ended(&mut self) {
        self.held = false;
    }

    pub fn momentum_started(&mut self) {
        self.held = true;
        self.seeking = false;
    }

    pub fn momentum_ended(&mut self) {
        self.held = false;
    }

    /// Called when the conversation's layout changed. Returns `true` if the caller should scroll to
    /// the end now; while held and following, remembers to catch up once the scroll settles.
    /// While paused (quoting), suppresses auto-scrolling and unpins so dismissing a quote never
    /// yanks the viewport away from the quoted passage.
    pub fn layout_changed(&mut self) -> bool {
        if self.paused {
            self.behind = false;
            self.away = true;
            return false;
        }
        if self.keeps_up() {
            self.behind = false;
            true
        } else {
            if self.follows() && self.held {
                self.behind = true;
            }
            false
        }
    }

    /// Called when scrolling comes to rest (`on_scroll_end`). Returns `true` if the conversation
    /// grew while held and is still following, so the caller should catch up to the end.
    pub fn settled(&mut self) -> bool {
        self.held = false;
        self.seeking = false;
        if self.paused {
            self.behind = false;
            return false;
        }
        std::mem::take(&mut self.behind) && self.keeps_up()
    }

    /// A wheel turned by `down`. Up leaves the end at once: while words stream in, the next growth
    /// would otherwise scroll back down before the scroll itself is heard of.
    pub fn wheel(&mut self, down: f32) {
        self.seeking = false;
        if down < 0.0 && self.at > 0.0 {
            self.away = true;
            self.behind = false;
        } else if down > 0.0 && self.end - self.at <= NEAR {
            self.away = false;
        }
    }

    /// Scrolled to `raw_at` of `end`, by whatever moved it. Nothing but the person scrolls up,
    /// unless the conversation itself got shorter. Offsets outside `[0, end]` (iOS/macOS
    /// rubber-banding, top/bottom content insets, or clamping after a shrink) are clamped before
    /// comparing so bouncing back to an edge never reads as scrolling up.
    pub fn moved(&mut self, raw_at: f32, end: f32) {
        let end = end.max(0.0);
        let at = raw_at.clamp(0.0, end);
        let up = at < self.at - 1.0;
        let down = at > self.at + 1.0 || (raw_at > end + 1.0 && raw_at > self.raw_at + 1.0);
        let shorter = end < self.end - 1.0;
        let at_end = end - at <= 1.0;
        (self.at, self.raw_at, self.end) = (at, raw_at, end);
        if end - at <= NEAR {
            self.seeking = false;
        }
        if up && !shorter && !at_end && !self.seeking {
            self.away = true;
            self.behind = false;
        } else if !self.paused && ((down && end - at <= NEAR) || (shorter && at_end)) {
            self.away = false;
        }
    }

    /// Steps by `delta` from the keyboard or a remote.
    pub fn step(&mut self, delta: f32) {
        self.seeking = false;
        let to = (self.at + delta).clamp(0.0, self.end);
        self.moved(to, self.end);
    }
}

#[cfg(test)]
mod tests {
    use super::Follow;

    fn at_end() -> Follow {
        let mut follow = Follow::default();
        follow.moved(1000.0, 1000.0);
        assert!(follow.keeps_up());
        follow
    }

    #[test]
    fn scrolling_up_by_any_means_stops_following_until_back_at_the_end() {
        // A wheel, before its scroll is heard of; then a nudge that stays near the end.
        let mut follow = at_end();
        follow.wheel(-1.0);
        assert!(!follow.keeps_up());
        follow.moved(990.0, 1000.0);
        assert!(!follow.follows(), "near the end, but on the way up");
        follow.moved(990.0, 1400.0);
        assert!(!follow.follows(), "growing does not bring it back");
        follow.moved(1380.0, 1400.0);
        assert!(follow.follows(), "scrolled back down to the end");

        // A scroll bar is dragged with no wheel and no finger.
        let mut follow = at_end();
        follow.moved(700.0, 1000.0);
        assert!(!follow.follows());

        let mut follow = at_end();
        follow.step(-240.0);
        assert!(!follow.follows());
        follow.step(240.0);
        assert!(follow.follows());
    }

    #[test]
    fn going_to_a_message_stays_there_as_the_conversation_grows() {
        let mut follow = at_end();
        follow.go_to(1000.0, 300.0, 1000.0);
        assert!(!follow.layout_changed(), "it grew before the way there began");
        follow.moved(600.0, 1200.0);
        follow.moved(300.0, 1200.0);
        assert!(!follow.settled() && !follow.follows());

        let mut follow = at_end();
        follow.go_to(1000.0, 980.0, 1000.0);
        assert!(!follow.layout_changed(), "a little up is away from the end too");
        follow.go_to(1000.0, 1000.0, 1000.0);
        assert!(follow.follows(), "the last message is at the end");
        follow.go_to(300.0, 980.0, 1000.0);
        assert!(follow.follows(), "it came down to the end");
    }

    #[test]
    fn a_finger_on_it_is_never_scrolled_against() {
        let mut follow = at_end();
        follow.drag_started();
        assert!(follow.follows() && !follow.keeps_up());
        assert!(!follow.layout_changed(), "growth while held does not scroll immediately");
        assert!(follow.settled(), "catches up once released if still following");
        assert!(!follow.settled(), "does not catch up again without new growth");
    }

    #[test]
    fn it_keeps_following_when_the_conversation_gets_shorter() {
        let mut follow = at_end();
        follow.moved(600.0, 600.0);
        assert!(follow.follows());
    }

    #[test]
    fn rubber_band_bounce_at_the_bottom_keeps_following() {
        // Already at the end: overscroll past `end` and spring back to `end`.
        let mut follow = at_end();
        follow.moved(1035.0, 1000.0);
        assert!(follow.follows());
        follow.moved(1000.0, 1000.0);
        assert!(follow.follows(), "bouncing back from overscroll must not unpin");

        // Scrolled up, then flicked down to the end with elastic bounce.
        let mut follow = at_end();
        follow.moved(500.0, 1000.0);
        assert!(!follow.follows());
        follow.moved(1040.0, 1000.0);
        assert!(follow.follows());
        follow.moved(1000.0, 1000.0);
        assert!(follow.follows(), "returning to the end with bounce must stay pinned");

        // Pulling down past the bottom while already at `end` with `away` set resumes following.
        let mut follow = at_end();
        follow.wheel(-1.0);
        assert!(!follow.follows());
        follow.moved(1025.0, 1000.0);
        assert!(follow.follows());
        follow.moved(1000.0, 1000.0);
        assert!(follow.follows());

        // Wheeling up during overscroll stays unpinned as the overscroll decreases.
        let mut follow = at_end();
        follow.moved(1030.0, 1000.0);
        follow.wheel(-10.0);
        follow.moved(1015.0, 1000.0);
        assert!(!follow.follows());
    }

    #[test]
    fn negative_inset_offset_on_open_keeps_following() {
        let mut follow = Follow::default();
        follow.moved(-103.0, 0.0);
        assert!(follow.follows(), "initial iOS nav bar inset must not unpin");
        follow.moved(-103.0, 1200.0);
        assert!(follow.follows(), "growth before first scroll_to_end stays pinned");

        let mut follow = Follow::default();
        follow.moved(0.0, 0.0);
        follow.moved(-103.0, 0.0);
        assert!(follow.follows(), "adjustedContentInset applying after mount must not unpin");
    }

    #[test]
    fn two_step_and_subpixel_shrink_keep_following() {
        // Content shrinks in one event, then the platform clamps the offset in the next.
        let mut follow = at_end();
        follow.moved(1000.0, 940.0);
        assert!(follow.follows());
        follow.moved(940.0, 940.0);
        assert!(follow.follows(), "clamping to a shorter end must not unpin");

        // Sub-pixel shrink where end shrinks < 1pt but rounded offset drops > 1pt.
        let mut follow = at_end();
        follow.moved(998.9, 999.3);
        assert!(follow.follows(), "sub-pixel shrink at the end must not unpin");

        // Bottom content inset shrinks (e.g. keyboard or safe area).
        let mut follow = at_end();
        follow.moved(1034.0, 1000.0);
        follow.moved(1000.0, 1000.0);
        assert!(follow.follows());
    }

    #[test]
    fn stale_upward_scroll_after_resume_following_does_not_unpin() {
        let mut follow = at_end();
        follow.moved(700.0, 1000.0);
        assert!(!follow.follows());
        follow.resume_following();
        assert!(follow.follows());
        // Throttled upward scroll arrives before programmatic scroll_to_end begins.
        follow.moved(650.0, 1000.0);
        assert!(follow.follows());
        follow.moved(980.0, 1000.0);
        assert!(follow.follows());
        // Once back at the end, dragging up stops following again.
        follow.moved(700.0, 1000.0);
        assert!(!follow.follows());
    }

    #[test]
    fn scrolling_up_while_held_cancels_pending_catch_up() {
        let mut follow = at_end();
        follow.drag_started();
        assert!(!follow.layout_changed());
        follow.moved(700.0, 1000.0);
        assert!(!follow.follows());
        follow.drag_ended();
        assert!(!follow.settled(), "must not jump to end after person dragged up");
    }

    #[test]
    fn quoting_pause_suppresses_auto_scroll_and_cancelling_does_not_yank_to_end() {
        let mut follow = at_end();
        follow.set_paused(true);
        assert!(!follow.keeps_up(), "paused quoting never auto-scrolls");
        assert!(!follow.layout_changed(), "streaming growth while quoting must not scroll");
        // Even a downward viewport clamp (e.g. keyboard opening) while quoting does not re-pin.
        follow.moved(1000.0, 1020.0);
        assert!(!follow.keeps_up());
        assert!(!follow.settled());

        // Cancelling quoting leaves `away` set so the next streaming token does not yank away.
        follow.set_paused(false);
        assert!(!follow.follows());
        assert!(!follow.layout_changed());

        // Sending the quote reply calls `resume_following()` and resumes following the end.
        follow.resume_following();
        assert!(follow.follows());
        assert!(follow.layout_changed());
    }
}
