use std::{cell::RefCell, collections::VecDeque};

use ghostty_vt::{
    screen::{Cell, CellContentTag, CellWide, Screen, TrackedGridRef},
    style::{Style, StyleColor, Underline},
    terminal::{Event, Mode, Options, Point, PointCoordinate, PointSpace, Terminal},
};
use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalLine, TerminalModes,
    TerminalMouseTracking, TerminalRun, TerminalSize, TerminalStyle,
};

use super::Restore;

const CELL_WIDTH: u32 = 8;
const CELL_HEIGHT: u32 = 17;
const BYTES_A_LINE: usize = 256;
const SNAPSHOT_MAGIC: &[u8; 8] = b"GHOSTSNP";
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct Kept {
    history: VecDeque<Option<TerminalLine>>,
    /// Pinned reference to a known scrollback line (`(y, tracked)` in `PointSpace::Screen`) so
    /// when the scrollback ring is full we shift out only the exact number of evicted front lines
    /// instead of wiping all 5,000 cached history rows on every chunk.
    anchor: Option<(usize, TrackedGridRef)>,
    screen: Vec<Option<TerminalLine>>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ClearParseState {
    #[default]
    Ground,
    Esc,
    Csi {
        param: u16,
        has_digit: bool,
        saw_three: bool,
    },
}

/// Streaming parser for `CSI ... 3 ... J` (clear scrollback) and `ESC c` (`RIS` full reset) so
/// split sequences across arbitrary chunk boundaries (e.g. `\x1b[3` + `J`) still invalidate history.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ScrollbackClearTracker {
    state: ClearParseState,
}

impl ScrollbackClearTracker {
    fn reset(&mut self) {
        self.state = ClearParseState::Ground;
    }

    fn feed(&mut self, bytes: &[u8]) -> bool {
        let mut cleared = false;
        for &byte in bytes {
            self.state = match (self.state, byte) {
                (_, 0x1b) => ClearParseState::Esc,
                (ClearParseState::Esc, b'c') => {
                    cleared = true;
                    ClearParseState::Ground
                }
                (ClearParseState::Esc, b'[') => ClearParseState::Csi { param: 0, has_digit: false, saw_three: false },
                (ClearParseState::Csi { param, saw_three, .. }, b'0'..=b'9') => ClearParseState::Csi {
                    param: param.saturating_mul(10).saturating_add(u16::from(byte - b'0')),
                    has_digit: true,
                    saw_three,
                },
                (ClearParseState::Csi { param, has_digit, saw_three }, b';') => ClearParseState::Csi {
                    param: 0,
                    has_digit: false,
                    saw_three: saw_three || (has_digit && param == 3),
                },
                (ClearParseState::Csi { param, has_digit, saw_three }, b'J') => {
                    if saw_three || (has_digit && param == 3) {
                        cleared = true;
                    }
                    ClearParseState::Ground
                }
                _ => ClearParseState::Ground,
            };
        }
        cleared
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum BlinkParseState {
    #[default]
    Ground,
    Esc,
    CsiStart,
    CsiPrivate {
        param: u16,
        seen: SeenModes,
    },
    CsiDecscusr {
        param: u16,
        has_digit: bool,
        saw_space: bool,
    },
}

/// Which of the modes [`CursorBlinkTracker`] follows one `CSI ? … h/l` sequence names.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SeenModes {
    blink: bool,
    alternate_screen: bool,
}

impl SeenModes {
    fn with(self, param: u16) -> Self {
        Self {
            blink: self.blink || param == 12,
            alternate_screen: self.alternate_screen || matches!(param, 47 | 1047 | 1049),
        }
    }
}

/// Streaming parser for explicit cursor-blink sequences (`CSI ? 12 h/l`, DECSCUSR `CSI Ps SP q`,
/// and `ESC c` full reset) so `Ghostty` distinguishes an explicit program steady/blinking request
/// (`Some(false)` / `Some(true)`) from the untouched terminal default (`None`).
///
/// What a full-screen program asks for lasts until it leaves the alternate screen: vim and nvim
/// exit with a steady cursor set, which would otherwise keep the shell's from ever blinking again.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CursorBlinkTracker {
    state: BlinkParseState,
    explicit: Option<bool>,
    /// The main screen's `explicit`, while the alternate screen shows.
    main_screen: Option<Option<bool>>,
}

impl CursorBlinkTracker {
    /// Starts over from a snapshot, which does not say what the main screen's program asked for
    /// while the alternate screen shows: that is taken to be the default.
    fn reset(&mut self, explicit: Option<bool>, alternate_screen: bool) {
        *self = Self { state: BlinkParseState::Ground, explicit, main_screen: alternate_screen.then_some(None) };
    }

    fn set_modes(&mut self, modes: SeenModes, on: bool) {
        if modes.alternate_screen {
            if on {
                self.main_screen.get_or_insert(self.explicit);
            } else if let Some(explicit) = self.main_screen.take() {
                self.explicit = explicit;
            }
        }
        if modes.blink {
            self.explicit = Some(on);
        }
    }

    fn effective(&self, ghostty_blinking: bool) -> Option<bool> {
        self.explicit.or_else(|| ghostty_blinking.then_some(true))
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.state = match (self.state, byte) {
                (_, 0x1b) => BlinkParseState::Esc,
                (BlinkParseState::Esc, b'[') => BlinkParseState::CsiStart,
                (BlinkParseState::Esc, b'c') => {
                    self.reset(None, false);
                    BlinkParseState::Ground
                }
                (BlinkParseState::CsiStart, b'?') => {
                    BlinkParseState::CsiPrivate { param: 0, seen: SeenModes::default() }
                }
                (BlinkParseState::CsiStart, b'0'..=b'9') => {
                    BlinkParseState::CsiDecscusr { param: u16::from(byte - b'0'), has_digit: true, saw_space: false }
                }
                (BlinkParseState::CsiStart, b' ') => {
                    BlinkParseState::CsiDecscusr { param: 0, has_digit: false, saw_space: true }
                }
                (BlinkParseState::CsiPrivate { param, seen }, b'0'..=b'9') => BlinkParseState::CsiPrivate {
                    param: param.saturating_mul(10).saturating_add(u16::from(byte - b'0')),
                    seen,
                },
                (BlinkParseState::CsiPrivate { param, seen }, b';') => {
                    BlinkParseState::CsiPrivate { param: 0, seen: seen.with(param) }
                }
                (BlinkParseState::CsiPrivate { param, seen }, b'h' | b'l') => {
                    self.set_modes(seen.with(param), byte == b'h');
                    BlinkParseState::Ground
                }
                (BlinkParseState::CsiDecscusr { param, saw_space: false, .. }, b'0'..=b'9') => {
                    BlinkParseState::CsiDecscusr {
                        param: param.saturating_mul(10).saturating_add(u16::from(byte - b'0')),
                        has_digit: true,
                        saw_space: false,
                    }
                }
                (BlinkParseState::CsiDecscusr { param, has_digit, saw_space: false }, b' ') => {
                    BlinkParseState::CsiDecscusr { param, has_digit, saw_space: true }
                }
                (BlinkParseState::CsiDecscusr { param, has_digit, saw_space: true }, b'q') => {
                    let style = if has_digit { param } else { 0 };
                    self.explicit = match style {
                        0 => None,
                        1 | 3 | 5 => Some(true),
                        2 | 4 | 6 => Some(false),
                        _ => self.explicit,
                    };
                    BlinkParseState::Ground
                }
                _ => BlinkParseState::Ground,
            };
        }
    }
}

pub(super) struct Ghostty {
    term: Terminal,
    size: TerminalSize,
    max_scrollback: usize,
    events: Vec<TerminalEmulatorEvent>,
    kept: RefCell<Kept>,
    blink: CursorBlinkTracker,
    clear_tracker: ScrollbackClearTracker,
}

impl Ghostty {
    pub(super) fn new(size: TerminalSize, scrollback: usize) -> Option<Self> {
        let options = Options { cols: size.cols, rows: size.rows, max_scrollback: scrollback * BYTES_A_LINE };
        let mut term = Terminal::new(options).ok()?;
        term.set_scrollback_max_lines(Some(scrollback)).ok()?;
        Some(Self {
            term,
            size,
            max_scrollback: scrollback,
            events: Vec::new(),
            kept: RefCell::default(),
            blink: CursorBlinkTracker::default(),
            clear_tracker: ScrollbackClearTracker::default(),
        })
    }

    fn scrolled_off(&self) -> usize {
        self.term.scrollback_rows().unwrap_or(0)
    }

    fn pin_history_anchor(&self, kept: &mut Kept, history_rows: usize) {
        if history_rows == 0 || kept.history.is_empty() {
            kept.anchor = None;
            return;
        }
        let target_y = history_rows - 1;
        if kept.anchor.as_ref().is_some_and(|(y, _)| *y == target_y) {
            return;
        }
        kept.anchor = u32::try_from(target_y)
            .ok()
            .and_then(|y| self.term.track_grid_ref(Point::Screen(PointCoordinate { x: 0, y })).ok())
            .map(|tracked| (target_y, tracked));
    }

    fn forget_screen(&self, history_before: usize, cleared_history: bool) {
        let mut kept = self.kept.borrow_mut();
        kept.screen.clear();
        let history_now = self.scrolled_off();
        if cleared_history || history_now == 0 || history_now < history_before {
            kept.history.clear();
            kept.anchor = None;
            return;
        }
        if self.max_scrollback > 0 && history_now >= self.max_scrollback && !kept.history.is_empty() {
            let shifted = kept.anchor.as_ref().and_then(|(old_y, tracked)| {
                let coord = tracked.point(PointSpace::Screen).ok()??;
                let new_y = coord.y as usize;
                (new_y <= *old_y).then_some((*old_y - new_y, new_y))
            });
            match shifted {
                Some((evicted, new_y)) => {
                    if evicted > 0 {
                        let drop_count = evicted.min(kept.history.len());
                        kept.history.drain(..drop_count);
                    }
                    if let Some((y, _)) = kept.anchor.as_mut() {
                        *y = new_y;
                    }
                    if kept.history.len() > history_now {
                        kept.history.truncate(history_now);
                    }
                }
                None => {
                    kept.history.clear();
                    kept.anchor = None;
                }
            }
        }
        self.pin_history_anchor(&mut kept, history_now);
    }

    fn read(&self, index: usize) -> TerminalLine {
        let (Ok(cols), Ok(y)) = (self.term.cols(), u32::try_from(index)) else { return TerminalLine::default() };
        let mut glyphs = ['\0'; 16];
        let mut scratch = String::with_capacity(16);
        let mut runs: Vec<TerminalRun> = Vec::new();
        for x in 0..cols {
            scratch.clear();
            let Some(style) = self.cell(x, y, &mut glyphs, &mut scratch) else { continue };
            match runs.last_mut() {
                Some(last) if last.style == style => last.text.push_str(&scratch),
                _ => runs.push(TerminalRun::new(scratch.clone(), style)),
            }
        }
        if let Some(last) = runs.last_mut().filter(|last| last.style == TerminalStyle::default()) {
            last.text.truncate(last.text.trim_end_matches(' ').len());
        }
        runs.retain(|run| !run.text.is_empty());
        TerminalLine::new(runs)
    }

    fn cell(&self, x: u16, y: u32, glyphs: &mut [char], out: &mut String) -> Option<TerminalStyle> {
        let at = self.term.grid_ref(Point::Screen(PointCoordinate { x, y })).ok()?;
        let cell = at.cell().ok()?;
        if matches!(cell.wide().ok()?, CellWide::SpacerTail | CellWide::SpacerHead) {
            return None;
        }
        match at.graphemes(glyphs) {
            Ok(0) => out.push(' '),
            Ok(n) => out.extend(glyphs[..n].iter().copied()),
            Err(_) => {
                let mut wide = ['\0'; 64];
                match at.graphemes(&mut wide) {
                    Ok(0) => out.push(' '),
                    Ok(n) => out.extend(wide[..n].iter().copied()),
                    Err(_) => out.push('\u{FFFD}'),
                }
            }
        }
        let mut style = at.style().unwrap_or_default();
        if style.bg_color == StyleColor::None {
            style.bg_color = erased_with(cell);
        }
        Some(style_of(style))
    }

    /// The mouse events the program tracks, which the terminal writes in SGR form alone.
    fn mouse_tracking(&self) -> Option<TerminalMouseTracking> {
        let on = |mode| self.term.mode(mode).unwrap_or(false);
        if !on(Mode::SGR_MOUSE) {
            return None;
        }
        [
            (Mode::ANY_MOUSE, TerminalMouseTracking::Move),
            (Mode::BUTTON_MOUSE, TerminalMouseTracking::Drag),
            (Mode::NORMAL_MOUSE, TerminalMouseTracking::Press),
        ]
        .into_iter()
        .find_map(|(mode, tracks)| on(mode).then_some(tracks))
    }
}

/// The background a cell was erased with. An erased cell holds no style, only the background of the
/// one it was erased in, as xterm's does: how vim fills each of its lines to the edge.
fn erased_with(cell: Cell) -> StyleColor {
    match cell.content_tag() {
        Ok(CellContentTag::BgColorPalette) => cell.bg_color_palette().map_or(StyleColor::None, StyleColor::Palette),
        Ok(CellContentTag::BgColorRgb) => cell.bg_color_rgb().map_or(StyleColor::None, StyleColor::Rgb),
        _ => StyleColor::None,
    }
}

fn color_of(color: StyleColor) -> Option<TerminalColor> {
    match color {
        StyleColor::None => None,
        StyleColor::Palette(index) => Some(TerminalColor::Indexed(index.0)),
        StyleColor::Rgb(rgb) => Some(TerminalColor::Rgb(rgb.r, rgb.g, rgb.b)),
    }
}

fn style_of(style: Style) -> TerminalStyle {
    let mut drawn = TerminalStyle::default();
    drawn.fg = color_of(style.fg_color);
    drawn.bg = color_of(style.bg_color);
    drawn.bold = style.bold;
    drawn.dim = style.faint;
    drawn.italic = style.italic;
    drawn.underline = style.underline != Underline::None;
    drawn.strikethrough = style.strikethrough;
    drawn.inverse = style.inverse;
    drawn.hidden = style.invisible;
    drawn
}

impl TerminalEmulator for Ghostty {
    fn feed(&mut self, bytes: &[u8]) {
        let compacted = icebow_proto::compact_viewport_repaints(bytes, self.size.rows);
        let bytes = compacted.as_ref();
        let before = self.scrolled_off();
        {
            let mut kept = self.kept.borrow_mut();
            self.pin_history_anchor(&mut kept, before);
        }
        let cleared_history = self.clear_tracker.feed(bytes);
        self.term.vt_write(bytes);
        self.blink.feed(bytes);
        self.forget_screen(before, cleared_history);
        for event in self.term.events() {
            match event {
                Event::PtyWrite(reply) => self.events.push(TerminalEmulatorEvent::Reply(reply)),
                Event::Bell => self.events.push(TerminalEmulatorEvent::Bell),
                Event::TitleChanged(title) => self.events.push(TerminalEmulatorEvent::Title(title)),
                _ => {}
            }
        }
    }

    fn resize(&mut self, size: TerminalSize) {
        self.size = size;
        let _ = self.term.resize(size.cols, size.rows, CELL_WIDTH, CELL_HEIGHT);
        *self.kept.borrow_mut() = Kept::default();
    }

    fn screen_size(&self) -> Option<TerminalSize> {
        Some(self.size)
    }

    fn line_count(&self) -> usize {
        self.term.total_rows().unwrap_or(0)
    }

    fn line(&self, index: usize) -> TerminalLine {
        if index >= self.line_count() {
            return TerminalLine::default();
        }
        let history = self.scrolled_off();
        let (at, in_history) = if index < history { (index, true) } else { (index - history, false) };
        if let Some(line) = {
            let kept = self.kept.borrow();
            if in_history { kept.history.get(at).cloned().flatten() } else { kept.screen.get(at).cloned().flatten() }
        } {
            return line;
        }
        let line = self.read(index);
        let mut kept = self.kept.borrow_mut();
        if in_history {
            if kept.history.len() <= at {
                kept.history.resize(at + 1, None);
            }
            kept.history[at] = Some(line.clone());
            self.pin_history_anchor(&mut kept, history);
        } else {
            if kept.screen.len() <= at {
                kept.screen.resize(at + 1, None);
            }
            kept.screen[at] = Some(line.clone());
        }
        line
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        self.term.is_cursor_visible().ok().filter(|shown| *shown)?;
        Some(self.cursor_position())
    }

    fn cursor_position(&self) -> TerminalCursor {
        let mut cursor = TerminalCursor::default();
        cursor.col = self.term.cursor_x().unwrap_or(0);
        cursor.row = self.term.cursor_y().unwrap_or(0);
        cursor.blinking = self.blink.effective(self.term.mode(Mode::CURSOR_BLINKING).unwrap_or(false));
        cursor
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        std::mem::take(&mut self.events)
    }

    fn modes(&self) -> TerminalModes {
        let mut modes = TerminalModes::default();
        modes.application_cursor = self.term.mode(Mode::DECCKM).unwrap_or(false);
        modes.bracketed_paste = self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        modes.alternate_screen = self.term.active_screen().is_ok_and(|screen| screen == Screen::Alternate);
        modes.mouse_tracking = self.mouse_tracking();
        modes
    }
}

impl Restore for Ghostty {
    fn restore(&mut self, bytes: &[u8]) -> Result<Option<usize>, ()> {
        if bytes.len() < SNAPSHOT_MAGIC.len() {
            return if SNAPSHOT_MAGIC.starts_with(bytes) { Ok(None) } else { Err(()) };
        }
        if !bytes.starts_with(SNAPSHOT_MAGIC) || bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(());
        }
        let mut decoder = ghostty_vt::snapshot::Decoder::from_slice(bytes);
        let ready = decoder.ready();
        if let Err(err) = ready {
            return match err {
                ghostty_vt::Error::InvalidValue => Ok(None),
                _ => Err(()),
            };
        }
        loop {
            match decoder.next_page() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(ghostty_vt::Error::InvalidValue) => return Ok(None),
                Err(_) => return Err(()),
            }
        }
        let consumed = decoder.source_offset().ok().flatten().unwrap_or(bytes.len());
        let mut restored = decoder.into_terminal().ok_or(())?;
        let _ = restored.set_scrollback_max_lines(Some(self.max_scrollback));
        // Keep the snapshot's authoritative (cols, rows) so trailing live PTY output parses
        // against the exact server grid until an explicit resize arrives.
        let cols = restored.cols().ok().unwrap_or(self.size.cols);
        let rows = restored.rows().ok().unwrap_or(self.size.rows);
        let snap_blinking = restored.mode(Mode::CURSOR_BLINKING).unwrap_or(false);
        self.size = TerminalSize::new(cols, rows);
        self.term = restored;
        self.blink.reset(snap_blinking.then_some(true), self.modes().alternate_screen);
        self.clear_tracker.reset();
        self.events.clear();
        *self.kept.borrow_mut() = Kept::default();
        Ok(Some(consumed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(emulator: &Ghostty) -> Vec<String> {
        (0..emulator.line_count()).map(|at| emulator.line(at).text()).collect()
    }

    #[test]
    fn output_becomes_styled_lines_and_queries_are_answered() {
        let mut emulator = Ghostty::new(TerminalSize::new(20, 3), 100).unwrap();
        emulator.feed(b"plain \x1b[1;31mred\x1b[0m\r\nnext\x1b[6n");
        let first = emulator.line(0);
        assert_eq!(first.text(), "plain red");
        let red = first.runs.iter().find(|run| run.text == "red").unwrap();
        assert!(red.style.bold);
        assert_eq!(red.style.fg, Some(TerminalColor::Indexed(1)));
        assert_eq!(emulator.cursor().map(|cursor| (cursor.col, cursor.row)), Some((4, 1)));
        assert_eq!(emulator.take_events(), [TerminalEmulatorEvent::Reply(b"\x1b[2;5R".to_vec())]);
    }

    #[test]
    fn a_line_erased_in_a_background_keeps_it_to_its_end() {
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 10).unwrap();
        // vim writes a line's text in its background, then erases the rest of the line in it.
        emulator.feed(b"\x1b[44mend\x1b[K\x1b[48;2;1;2;3m\r\n\x1b[K\x1b[0m");
        let on = |color| {
            let mut style = TerminalStyle::default();
            style.bg = Some(color);
            style
        };
        assert_eq!(emulator.line(0).runs, [TerminalRun::new("end       ", on(TerminalColor::Indexed(4)))]);
        assert_eq!(emulator.line(1).runs, [TerminalRun::new(" ".repeat(10), on(TerminalColor::Rgb(1, 2, 3)))]);
    }

    #[test]
    fn lines_scrolled_off_are_kept_before_the_screen() {
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 100).unwrap();
        emulator.feed(b"one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(texts(&emulator), ["one", "two", "three", "four"]);
        emulator.feed(b"\x1b[?1h\x1b[?2004h");
        let modes = emulator.modes();
        assert!(modes.application_cursor && modes.bracketed_paste);
    }

    #[test]
    fn a_full_screen_program_is_on_the_alternate_screen_until_it_leaves() {
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 10).unwrap();
        assert!(!emulator.modes().alternate_screen);
        emulator.feed(b"\x1b[?1049hvim");
        assert!(emulator.modes().alternate_screen);
        emulator.feed(b"\x1b[?1049l");
        assert!(!emulator.modes().alternate_screen);
    }

    #[test]
    fn a_program_tracks_the_mouse_until_it_stops_and_after_a_snapshot() {
        use TerminalMouseTracking::{Drag, Move, Press};
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 10).unwrap();
        for (output, tracked) in [
            // Only the SGR form is written.
            ("\x1b[?1000h", None),
            ("\x1b[?1006h", Some(Press)),
            ("\x1b[?1002h", Some(Drag)),
            ("\x1b[?1003h", Some(Move)),
            ("\x1b[?1003;1002;1000;1006l", None),
            ("\x1b[?1002;1006h", Some(Drag)),
            ("\x1bc", None),
            ("\x1b[?1049h\x1b[?1003;1006h", Some(Move)),
        ] {
            emulator.feed(output.as_bytes());
            assert_eq!(emulator.modes().mouse_tracking, tracked, "{output:?}");
        }

        // Attached (Rex) while the program runs.
        let snapshot = ghostty_vt::snapshot::encode(&emulator.term).unwrap();
        let mut client = Ghostty::new(TerminalSize::new(10, 2), 10).unwrap();
        client.restore(snapshot.as_ref()).unwrap().unwrap();
        assert_eq!(client.modes().mouse_tracking, Some(Move));
    }

    #[test]
    fn a_wide_character_is_one_glyph_over_two_cells() {
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 10).unwrap();
        emulator.feed("a\u{6f22}b".as_bytes());
        assert_eq!(emulator.line(0).text(), "a\u{6f22}b");
        assert_eq!(emulator.cursor().map(|cursor| cursor.col), Some(4));
    }

    #[test]
    fn the_title_and_the_bell_are_told() {
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 10).unwrap();
        emulator.feed(b"\x1b]0;build\x07\x07");
        assert_eq!(emulator.take_events(), [TerminalEmulatorEvent::Title("build".into()), TerminalEmulatorEvent::Bell]);
    }

    #[test]
    fn csi_3j_clears_cached_scrollback_even_when_new_lines_scroll_in_same_chunk() {
        let mut emulator = Ghostty::new(TerminalSize::new(10, 2), 100).unwrap();
        emulator.feed(b"stale1\r\nstale2\r\nscreen1\r\nscreen2");
        assert_eq!(texts(&emulator), ["stale1", "stale2", "screen1", "screen2"]);
        // Clear screen + scrollback (`CSI 2 J` + `CSI 3 J` + `CSI H`) and immediately scroll 2 new lines in one feed.
        emulator.feed(b"\x1b[2J\x1b[3J\x1b[Hfresh1\r\nfresh2\r\nfresh3\r\nfresh4");
        assert_eq!(texts(&emulator), ["fresh1", "fresh2", "fresh3", "fresh4"]);
    }

    #[test]
    fn restores_ghostty_snapshot_handles_truncation_and_reports_trailing_offset() {
        let mut src = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        src.feed(b"first\r\n\x1b[32mgreen\x1b[0m\r\nprompt> ");
        let snap = ghostty_vt::snapshot::encode(&src.term).unwrap();

        let mut dst = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        // Non-snapshot bytes fail immediately.
        assert_eq!(dst.restore(b"plain vt output"), Err(()));
        // Partial magic and truncated snapshot ask for more bytes.
        assert_eq!(dst.restore(&snap[..4]), Ok(None));
        assert_eq!(dst.restore(&snap[..snap.len() - 4]), Ok(None));

        // Complete snapshot followed by trailing live PTY output reports exact boundary.
        let mut combined = snap.as_ref().to_vec();
        combined.extend_from_slice(b"ls\r\n");
        let consumed = dst.restore(&combined).unwrap().unwrap();
        assert_eq!(consumed, snap.len());
        assert_eq!(dst.line(0).text(), "first");
        assert_eq!(dst.line(1).text(), "green");
        assert_eq!(dst.line(2).text(), "prompt>");

        dst.feed(&combined[consumed..]);
        assert_eq!(dst.line(2).text(), "prompt> ls");
    }

    #[test]
    fn restore_snapshot_keeps_server_grid_dimensions_without_reflow() {
        let mut server = Ghostty::new(TerminalSize::new(46, 18), 100).unwrap();
        server.feed(
            b"~ took 1m7s\r\n> pwd && echo ENV=$ICEBOW_SESSION:$ICEBOW_REX_CLIENT && echo HINT=$ICEBOW_REPLY_HINT",
        );
        let snap = ghostty_vt::snapshot::encode(&server.term).unwrap();

        // Restoring a 46x18 server snapshot into a 150x46 desktop emulator must preserve 46x18
        // so cursor-up after a 2-row wrapped prompt stays on the prompt instead of jumping up.
        let mut desktop = Ghostty::new(TerminalSize::new(150, 46), 100).unwrap();
        let consumed = desktop.restore(snap.as_ref()).unwrap().unwrap();
        assert_eq!(consumed, snap.len());
        assert_eq!(desktop.screen_size(), Some(TerminalSize::new(46, 18)));
        // Move up 1 row (from wrapped continuation row back to prompt start row) and verify row 1.
        desktop.feed(b"\x1b[1A\r> ok");
        assert_eq!(desktop.line(0).text(), "~ took 1m7s");
        assert!(desktop.line(1).text().starts_with("> ok"));
    }

    #[test]
    fn conpty_fullscreen_repaints_do_not_overflow_smaller_viewports_into_scrollback() {
        let mut full_out = b"\x1b[?25l\x1b[8;52;168t\x1b[HPS C:\\Users\\Rocky>\x1b[K\r\n".to_vec();
        for _ in 0..50 {
            full_out.extend_from_slice(b"\x1b[K\r\n");
        }
        full_out.extend_from_slice(b"\x1b[K\x1b[1;20H\x1b[?25h");

        let mut dock_out = b"\x1b[?25l\x1b[HPS C:\\Users\\Rocky>\x1b[K\r\n".to_vec();
        for _ in 0..47 {
            dock_out.extend_from_slice(b"\x1b[K\r\n");
        }
        dock_out.extend_from_slice(b"\x1b[K\x1b[1;20H\x1b[?25h");

        // Restoring from fullscreen (52 -> 49 rows) or keyboard-open (52 -> 24 rows) must not
        // push duplicate prompts or empty lines into scrollback.
        for rows in [49, 24] {
            let mut emu = Ghostty::new(TerminalSize::new(55, rows), 5000).unwrap();
            let mut replay =
                b"\x1b[?9001h\x1b[?1004h\x1b[?25l\x1b[2J\x1b[m\x1b[HPS C:\\Users\\Rocky>\x1b[1C\x1b[?25h".to_vec();
            replay.extend_from_slice(&full_out);
            replay.extend_from_slice(&dock_out);
            emu.feed(&replay);
            assert_eq!(emu.scrolled_off(), 0, "expected no blank scrollback at {rows} rows");
            assert_eq!(emu.line(0).text(), "PS C:\\Users\\Rocky>");
            assert_eq!(emu.cursor().map(|cursor| (cursor.col, cursor.row)), Some((19, 0)));
        }

        // A partial-screen repaint (< rows) must still leave a bottom status bar intact.
        let mut tui = Ghostty::new(TerminalSize::new(20, 6), 100).unwrap();
        tui.feed(b"\x1b[6;1HSTATUS");
        tui.feed(b"\x1b[?25l\x1b[Hheader\x1b[K\r\n\x1b[K\r\n\x1b[K\x1b[1;7H\x1b[?25h");
        assert_eq!(tui.line(0).text(), "header");
        assert_eq!(tui.line(5).text(), "STATUS");
    }

    #[test]
    fn restore_snapshot_preserves_hidden_cursor_for_custom_tui_carets() {
        let mut server = Ghostty::new(TerminalSize::new(48, 12), 100).unwrap();
        // Full-screen TUIs like agy hide the hardware cursor (DECTCEM off) and draw their own
        // reverse-video caret in the input box while printing a bottom status line ending at "high".
        server.feed(b"\x1b[?25l> \x1b[7m \x1b[0m\r\n? for shortcuts   auto . Gemini . high");
        assert!(server.cursor().is_none());

        let snap = ghostty_vt::snapshot::encode(&server.term).unwrap();
        let mut client = Ghostty::new(TerminalSize::new(48, 12), 100).unwrap();
        let consumed = client.restore(snap.as_ref()).unwrap().unwrap();
        assert_eq!(consumed, snap.len());
        assert!(client.cursor().is_none(), "restored snapshot must keep DECTCEM hidden");
        assert!(client.line(1).text().ends_with("high"));
    }

    #[test]
    fn a_full_screen_programs_cursor_blink_ends_when_it_leaves_the_alternate_screen() {
        // What nvim, then vim, sets and leaves set on exit.
        for (enter, exit) in [
            (b"\x1b[?1049h\x1b[2 q".as_slice(), b"\x1b[2 q\x1b[?25h\x1b[?1049l\x1b[?25h".as_slice()),
            (b"\x1b[?1049h\x1b[?12h\x1b[?12l", b"\x1b[?1049l\x1b[?25h"),
        ] {
            let mut emu = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
            emu.feed(b"$ ");
            emu.feed(enter);
            assert_eq!(emu.cursor().unwrap().blinking, Some(false));
            emu.feed(exit);
            assert_eq!(emu.cursor().unwrap().blinking, None);
        }

        // What the shell asked for itself is back, however often the program enters.
        let mut emu = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        emu.feed(b"\x1b[6 q\x1b[?1049h\x1b[5 q\x1b[?1049h");
        assert_eq!(emu.cursor().unwrap().blinking, Some(true));
        emu.feed(b"\x1b[?1049l");
        assert_eq!(emu.cursor().unwrap().blinking, Some(false));
        // Leaving a screen that is not showing changes nothing.
        emu.feed(b"\x1b[?1049l");
        assert_eq!(emu.cursor().unwrap().blinking, Some(false));

        // Attached (Rex) while the program runs.
        let mut server = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        server.feed(b"$ \x1b[?1049h\x1b[2 q");
        let snap = ghostty_vt::snapshot::encode(&server.term).unwrap();
        let mut client = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        client.restore(snap.as_ref()).unwrap().unwrap();
        client.feed(b"\x1b[2 q\x1b[?1049l");
        assert_eq!(client.cursor().unwrap().blinking, None);
    }

    #[test]
    fn cursor_blink_tracks_dec_mode_12_decscusr_split_chunks_and_snapshots() {
        let mut emu = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        assert_eq!(emu.cursor().unwrap().blinking, None);

        // DEC mode 12 on/off (including multi-parameter forms).
        emu.feed(b"\x1b[?25;12h");
        assert_eq!(emu.cursor().unwrap().blinking, Some(true));
        emu.feed(b"\x1b[?12l");
        assert_eq!(emu.cursor().unwrap().blinking, Some(false));

        // DECSCUSR split across chunks: blinking bar (5), steady block (2), reset (0).
        emu.feed(b"\x1b[5");
        emu.feed(b" q");
        assert_eq!(emu.cursor().unwrap().blinking, Some(true));
        emu.feed(b"\x1b[2 ");
        emu.feed(b"q");
        assert_eq!(emu.cursor().unwrap().blinking, Some(false));
        emu.feed(b"\x1b[0 q");
        assert_eq!(emu.cursor().unwrap().blinking, None);

        // Full reset (RIS) restores untouched default.
        emu.feed(b"\x1b[1 q");
        assert_eq!(emu.cursor().unwrap().blinking, Some(true));
        emu.feed(b"\x1bc");
        assert_eq!(emu.cursor().unwrap().blinking, None);

        // Rex snapshot with default non-blinking server state restores `None` (follows app default),
        // while a snapshot with explicit blinking restores `Some(true)`.
        let mut plain_server = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        plain_server.feed(b"$ ");
        let plain_snap = ghostty_vt::snapshot::encode(&plain_server.term).unwrap();
        let mut client = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        client.restore(plain_snap.as_ref()).unwrap().unwrap();
        assert_eq!(client.cursor().unwrap().blinking, None);

        // Live DECSCUSR after snapshot overrides and resets cleanly.
        client.feed(b"\x1b[2 q");
        assert_eq!(client.cursor().unwrap().blinking, Some(false));
        client.feed(b"\x1b[0 q");
        assert_eq!(client.cursor().unwrap().blinking, None);

        let mut blinking_server = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        blinking_server.feed(b"\x1b[5 q$ ");
        let blinking_snap = ghostty_vt::snapshot::encode(&blinking_server.term).unwrap();
        let mut client2 = Ghostty::new(TerminalSize::new(20, 4), 100).unwrap();
        client2.restore(blinking_snap.as_ref()).unwrap().unwrap();
        assert_eq!(client2.cursor().unwrap().blinking, Some(true));
    }

    #[test]
    fn full_scrollback_preserves_cached_history_and_shifts_evicted_rows() {
        let mut emu = Ghostty::new(TerminalSize::new(20, 3), 5).unwrap();
        for i in 0..10 {
            emu.feed(format!("line-{i}\r\n").as_bytes());
        }
        let history_len = emu.scrolled_off();
        assert!(history_len >= 5, "scrollback should be full: {history_len}");
        // Populate the full history cache.
        let before: Vec<String> = (0..history_len).map(|i| emu.line(i).text()).collect();
        assert_eq!(emu.kept.borrow().history.iter().filter(|l| l.is_some()).count(), history_len);

        // In-place screen repaint without scrolling must NOT wipe any cached history lines.
        emu.feed(b"\x1b[1;1Hrepaint");
        assert_eq!(
            emu.kept.borrow().history.iter().filter(|l| l.is_some()).count(),
            history_len,
            "in-place screen update at full scrollback must keep cached history intact"
        );

        // Scrolling 1 new line evicts only 1 cached history line, keeping the rest cached and accurate.
        emu.feed(b"\x1b[3;1H\r\nline-10\r\n");
        let kept_after = emu.kept.borrow().history.iter().filter(|l| l.is_some()).count();
        assert!(kept_after > 0, "small scroll at full scrollback must preserve un-evicted cached history");
        let after: Vec<String> = (0..emu.scrolled_off()).map(|i| emu.line(i).text()).collect();
        assert_ne!(after, before);
        // Fresh read from Ghostty grid must match cached `line()` for every history row.
        for (idx, cached_text) in after.iter().enumerate() {
            assert_eq!(*cached_text, emu.read(idx).text(), "row {idx} cache mismatch after shift");
        }
    }

    #[test]
    fn split_csi_3j_across_chunks_clears_cached_scrollback() {
        let mut emu = Ghostty::new(TerminalSize::new(20, 3), 20).unwrap();
        for i in 0..8 {
            emu.feed(format!("old-{i}\r\n").as_bytes());
        }
        assert!(emu.scrolled_off() > 0);
        let _ = emu.line(0);
        assert!(!emu.kept.borrow().history.is_empty());

        // Split `\x1b[3J` across two chunks AND immediately scroll new lines in the same second chunk.
        emu.feed(b"\x1b[3");
        emu.feed(b"J\x1b[2J\x1b[Hnew-0\r\nnew-1\r\nnew-2\r\nnew-3\r\nnew-4\r\n");
        assert!(
            emu.line(0).text().contains("new-"),
            "split CSI 3 J must invalidate cached old scrollback, got {:?}",
            emu.line(0).text()
        );
    }
}
