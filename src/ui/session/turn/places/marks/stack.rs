//! Where the lines stand beside a conversation, and how far each reaches.

/// How far apart the lines are, in a short conversation and in a long one.
const LOOSE: f32 = 12.0;
const TIGHT: f32 = 5.0;
/// How much of the pane's height they take at most.
const SHARE: f32 = 0.6;
/// How far in from an end with more lines behind it they fade out.
const FADE: f32 = 18.0;
/// How far from the pointer lines still reach out to it.
const PULL: f32 = 20.0;

/// The lines of a conversation, one below the other. Those a pane has no room for are behind its ends.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Stack {
    count: usize,
    pub pitch: f32,
    /// How tall what shows of them is.
    pub tall: f32,
}

impl Stack {
    pub fn of(count: usize, pane: f32) -> Self {
        let most = pane * SHARE;
        let pitch = (most / count.max(1) as f32).clamp(TIGHT, LOOSE);
        Self { count, pitch, tall: (pitch * count as f32).min(most) }
    }

    pub fn all(self) -> f32 {
        self.pitch * self.count as f32
    }

    pub fn middle(self, index: usize) -> f32 {
        (index as f32 + 0.5) * self.pitch
    }

    /// The line at `y`, or the nearest to it.
    pub fn nearest(self, y: f32) -> usize {
        ((y / self.pitch).max(0.0) as usize).min(self.count.saturating_sub(1))
    }

    /// How much of the lines is above those that show, for `index` to be amid them.
    pub fn shift(self, index: usize) -> f32 {
        (self.middle(index) - self.tall / 2.0).clamp(0.0, self.hidden())
    }

    /// How much of line `index` shows with `shift` of them above.
    pub fn shows(self, index: usize, shift: f32) -> f32 {
        let down = self.middle(index) - shift;
        let above = if shift > 0.5 { down / FADE } else { 1.0 };
        let below = if self.hidden() - shift > 0.5 { (self.tall - down) / FADE } else { 1.0 };
        above.min(below).clamp(0.0, 1.0)
    }

    fn hidden(self) -> f32 {
        (self.all() - self.tall).max(0.0)
    }
}

/// How long the lines are, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Lines {
    /// How far they begin from the pane's edge.
    pub edge: f32,
    rest: f32,
    here: f32,
    pub most: f32,
}

impl Lines {
    const FULL: Self = Self { edge: 12.0, rest: 14.0, here: 26.0, most: 36.0 };
    /// Beside a conversation that fills its pane.
    const SLIM: Self = Self { edge: 4.0, rest: 5.0, here: 9.0, most: 12.0 };

    /// Those that `gutter` points beside the conversation have room for.
    pub fn within(gutter: f32) -> Self {
        if gutter >= Self::FULL.edge + Self::FULL.most + 8.0 { Self::FULL } else { Self::SLIM }
    }

    /// How wide a strip they are pointed at in.
    pub fn strip(self) -> f32 {
        self.edge + self.most
    }

    /// How long line `index` of `stack` is, `here` when its message is the one read, with the pointer
    /// at `pointer` down the stack.
    pub fn long(self, stack: Stack, index: usize, here: bool, pointer: Option<f32>) -> f32 {
        let own = if here { self.here } else { self.rest };
        let Some(y) = pointer else { return own };
        if stack.nearest(y) == index {
            return self.most;
        }
        let away = (stack.middle(index) - y) / PULL;
        own.max(self.rest + (self.most - self.rest) * (-away * away).exp())
    }
}

#[cfg(test)]
mod tests {
    use super::{Lines, Stack};

    #[test]
    fn lines_draw_closer_and_then_go_behind_the_ends_as_a_conversation_gets_longer() {
        let short = Stack::of(10, 600.0);
        assert_eq!((short.pitch, short.tall, short.shift(9)), (12.0, 120.0, 0.0));
        let long = Stack::of(60, 600.0);
        assert_eq!((long.pitch, long.tall, long.shift(59)), (6.0, 360.0, 0.0));

        let longest = Stack::of(200, 600.0);
        assert_eq!((longest.pitch, longest.tall, longest.all()), (5.0, 360.0, 1000.0));
        assert_eq!(longest.shift(0), 0.0);
        assert_eq!(longest.shift(100), 322.5, "the one read is in the middle");
        assert_eq!(longest.shift(199), 640.0, "the last ends the stack");
        assert_eq!(longest.shows(0, 0.0), 1.0, "nothing is above the first");
        assert!(longest.shows(71, 0.0) < 0.2, "more are below");
        assert_eq!(longest.shows(100, 322.5), 1.0);
        assert_eq!(longest.shows(199, 640.0), 1.0);
    }

    #[test]
    fn an_empty_pane_or_conversation_has_no_lines_to_trip_over() {
        for stack in [Stack::of(0, 600.0), Stack::of(4, 0.0), Stack::default()] {
            assert_eq!(stack.shift(0).max(0.0), stack.shift(0));
            assert_eq!(stack.nearest(-5.0), 0);
        }
        assert_eq!(Stack::of(4, 600.0).nearest(900.0), 3);
    }

    #[test]
    fn lines_reach_out_to_the_pointer_the_nearest_furthest() {
        let stack = Stack::of(10, 600.0);
        let lines = Lines::within(200.0);
        let long = |index, pointer| lines.long(stack, index, index == 9, pointer);
        assert_eq!((long(0, None), long(9, None)), (14.0, 26.0), "the one read is longer");
        let near: Vec<f32> = (0..10).map(|index| long(index, Some(55.0))).collect();
        assert_eq!(near[4], 36.0);
        assert!(near[3] > near[2] && near[2] > near[1] && near[5] > near[6]);
        assert!(near[9] >= 26.0, "it stays longer");
        assert!(Lines::within(16.0).strip() <= 16.0, "beside a conversation that fills its pane");
    }
}
