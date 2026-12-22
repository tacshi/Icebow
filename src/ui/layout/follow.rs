//! Whether a conversation keeps to its end as it grows, or stays where the person is reading.

/// How near the end counts as there, for someone scrolling down to it.
const NEAR: f32 = 40.0;

/// Where a conversation is scrolled to, and whether it follows its end. It follows until the person
/// scrolls up by any means, and again once they come back down to the end.
#[derive(Debug, Default)]
pub(super) struct Follow {
    /// The offset last seen, and the furthest it goes.
    pub at: f32,
    end: f32,
    /// A finger is on it, or it coasts from one: nothing else may move it.
    pub held: bool,
    away: bool,
}

impl Follow {
    pub fn follows(&self) -> bool {
        !self.away
    }

    /// Whether to go to the end now that the conversation has grown.
    pub fn keeps_up(&self) -> bool {
        !self.away && !self.held
    }

    pub fn resume_following(&mut self) {
        self.away = false;
        self.held = false;
    }

    /// A wheel turned by `down`. Up leaves the end at once: while words stream in, the next growth
    /// would otherwise scroll back down before the scroll itself is heard of.
    pub fn wheel(&mut self, down: f32) {
        if down < 0.0 && self.at > 0.0 {
            self.away = true;
        }
    }

    /// Scrolled to `at` of `end`, by whatever moved it. Nothing but the person scrolls up, unless
    /// the conversation itself got shorter.
    pub fn moved(&mut self, at: f32, end: f32) {
        let (up, down) = (at < self.at - 1.0, at > self.at + 1.0);
        let shorter = end < self.end - 1.0;
        (self.at, self.end) = (at, end);
        if up && !shorter {
            self.away = true;
        } else if (down && end - at <= NEAR) || (shorter && end - at <= 1.0) {
            self.away = false;
        }
    }

    /// Steps by `delta` from the keyboard or a remote.
    pub fn step(&mut self, delta: f32) {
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
    fn a_finger_on_it_is_never_scrolled_against() {
        let mut follow = at_end();
        follow.held = true;
        assert!(follow.follows() && !follow.keeps_up());
    }

    #[test]
    fn it_keeps_following_when_the_conversation_gets_shorter() {
        let mut follow = at_end();
        follow.moved(600.0, 600.0);
        assert!(follow.follows());
    }
}
