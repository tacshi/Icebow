use std::cell::RefCell;

use ghostty_vt::{
    screen::{Cell, CellContentTag, CellWide, Screen},
    style::{Style, StyleColor, Underline},
    terminal::{Event, Mode, Options, Point, PointCoordinate, Terminal},
};
use nsh_base::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalEmulatorFactory, TerminalLine,
    TerminalModes, TerminalRun, TerminalSize, TerminalStyle,
};

const CELL_WIDTH: u32 = 8;
const CELL_HEIGHT: u32 = 17;
const BYTES_A_LINE: usize = 256;

pub(crate) fn factory() -> TerminalEmulatorFactory {
    TerminalEmulatorFactory::new(|size, scrollback| match Ghostty::new(size, scrollback) {
        Some(ghostty) => Box::new(ghostty) as Box<dyn TerminalEmulator>,
        None => Box::new(nsh_base::VtEmulator::new(size, scrollback)),
    })
}

#[derive(Default)]
struct Kept {
    history: Vec<Option<TerminalLine>>,
    screen: Vec<Option<TerminalLine>>,
}

struct Ghostty {
    term: Terminal,
    max_scrollback: usize,
    events: Vec<TerminalEmulatorEvent>,
    kept: RefCell<Kept>,
}

impl Ghostty {
    fn new(size: TerminalSize, scrollback: usize) -> Option<Self> {
        let options = Options { cols: size.cols, rows: size.rows, max_scrollback: scrollback * BYTES_A_LINE };
        let mut term = Terminal::new(options).ok()?;
        term.set_scrollback_max_lines(Some(scrollback)).ok()?;
        Some(Self { term, max_scrollback: scrollback, events: Vec::new(), kept: RefCell::default() })
    }

    fn scrolled_off(&self) -> usize {
        self.term.scrollback_rows().unwrap_or(0)
    }

    fn forget_screen(&self, history_before: usize, cleared_history: bool) {
        let mut kept = self.kept.borrow_mut();
        kept.screen.clear();
        let history_now = self.scrolled_off();
        if cleared_history
            || history_now < history_before
            || (self.max_scrollback > 0 && history_now >= self.max_scrollback)
        {
            kept.history.clear();
        }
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

/// Detects whether `bytes` contains `CSI 3 J` (clear scrollback) or `ESC c` (`RIS` full reset)
/// so cached `kept.history` lines are invalidated even when new lines scroll off in the same chunk.
fn contains_scrollback_clear(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            match bytes.get(i + 1) {
                Some(b'c') => return true,
                Some(b'[') => {
                    let start = i + 2;
                    let mut end = start;
                    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b';') {
                        end += 1;
                    }
                    if bytes.get(end) == Some(&b'J')
                        && bytes[start..end].split(|&b| b == b';').any(|param| param == b"3")
                    {
                        return true;
                    }
                    i = end;
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

impl TerminalEmulator for Ghostty {
    fn feed(&mut self, bytes: &[u8]) {
        let before = self.scrolled_off();
        let cleared_history = contains_scrollback_clear(bytes);
        self.term.vt_write(bytes);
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
        let _ = self.term.resize(size.cols, size.rows, CELL_WIDTH, CELL_HEIGHT);
        *self.kept.borrow_mut() = Kept::default();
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
            let rows = if in_history { &kept.history } else { &kept.screen };
            rows.get(at).cloned().flatten()
        } {
            return line;
        }
        let line = self.read(index);
        let mut kept = self.kept.borrow_mut();
        let rows = if in_history { &mut kept.history } else { &mut kept.screen };
        if rows.len() <= at {
            rows.resize(at + 1, None);
        }
        rows[at] = Some(line.clone());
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
        modes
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
    fn links_libghostty_vt_1_1_0() {
        assert_eq!(ghostty_vt::build_info::version_string().unwrap(), "1.1.0");
    }
}
