use std::{fmt::Write as _, num::NonZeroU16, path::PathBuf};

use icebow_proto::{Bytes, Cells, MAX_FRAME, ProgramStatus};
use vt100::{Callbacks, Color, Parser, Screen};

use super::whereabouts;

/// Maximum number of output bytes to wait for an incomplete escape/UTF-8 sequence to return to
/// ground before applying a deferred resize anyway, so an unterminated OSC/DCS cannot pin the
/// mirror at the old size forever.
const MAX_DEFERRED_RESIZE_BYTES: usize = 4096;

#[derive(Clone, Copy)]
struct PendingResize {
    rows: NonZeroU16,
    cols: NonZeroU16,
    waited: usize,
}

/// The host's own copy of a terminal's screen, kept to hear what its program asks of its terminal:
/// what kind of terminal it is, where the cursor is, which of its modes are on, how big it is,
/// which capabilities it has, and to copy text. The host answers and copies, as tmux and mosh do,
/// and not the devices that show the terminal: so each question gets one answer, at once, however
/// many devices show it and while none does, and nothing is answered or copied again when a device
/// that comes later is shown what was printed before.
pub(crate) struct Asks {
    copy: Parser<Listening>,
    capabilities: Capabilities,
    /// Whether the byte stream fed to `copy` is at ground (not mid-sequence), mirroring the
    /// `vt100` parser's state so a resize never injects the reflow rebuild mid-sequence.
    vt: VtGround,
    /// A resize that arrived mid-sequence, applied once the stream reaches ground again (or once
    /// `MAX_DEFERRED_RESIZE_BYTES` have passed).
    pending_resize: Option<PendingResize>,
}

/// What a program asked of its terminal in what it printed.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Asked {
    /// The answers, to be sent to it as they are.
    pub answers: Vec<u8>,
    /// Text it asked to have copied (OSC 52), the last if it asked more than once.
    pub copied: Option<String>,
    /// Program status change reported via OSC 7501: `Some(Some(status))` sets an active status,
    /// `Some(None)` clears back to idle.
    pub program_status: Option<Option<ProgramStatus>>,
    /// The folder a shell said it is in, the last if it said more than one.
    pub folder: Option<PathBuf>,
}

impl Asks {
    pub(crate) fn new(size: Cells) -> Self {
        let (rows, cols) = dimensions(size).unwrap_or((Parser::DEFAULT_ROWS, Parser::DEFAULT_COLS));
        Self {
            copy: Parser::new_with_callbacks(rows, cols, 0, Listening::default()),
            capabilities: Capabilities::default(),
            vt: VtGround::default(),
            pending_resize: None,
        }
    }

    /// Takes what the program printed: what it asked there. A capability it asks for is answered in
    /// its place among the other answers, as a program waits for them in the order it asked.
    pub(crate) fn heard(&mut self, printed: &[u8]) -> Asked {
        let mut rest = printed;
        let mut program_status = None;
        while !rest.is_empty() {
            if self.pending_resize.is_some() && self.vt.is_ground() {
                self.apply_pending_resize();
                continue;
            }
            if self.pending_resize.is_some() {
                // Feed one byte at a time until the stream reaches ground (or the deferral
                // budget expires), so a sequence split across chunks (and any query it completes)
                // is answered whole at the old size before the deferred reflow rebuild is injected.
                let (read, answer, status) = self.capabilities.read(&rest[..1]);
                let read = read.max(1).min(rest.len());
                self.copy.process(&rest[..read]);
                self.vt.feed(&rest[..read]);
                if let Some(answer) = answer {
                    self.copy.callbacks_mut().answered(&answer);
                }
                if status.is_some() {
                    program_status = status;
                }
                rest = &rest[read..];
                if let Some(pending) = self.pending_resize.as_mut() {
                    pending.waited += read;
                    if !self.vt.is_ground() && pending.waited >= MAX_DEFERRED_RESIZE_BYTES {
                        self.apply_pending_resize();
                        self.vt = VtGround::default();
                    }
                }
                continue;
            }
            let (read, answer, status) = self.capabilities.read(rest);
            self.copy.process(&rest[..read]);
            self.vt.feed(&rest[..read]);
            if let Some(answer) = answer {
                self.copy.callbacks_mut().answered(&answer);
            }
            if status.is_some() {
                program_status = status;
            }
            rest = &rest[read..];
        }
        if self.pending_resize.is_some() && self.vt.is_ground() {
            self.apply_pending_resize();
        }
        let mut asked = self.copy.callbacks_mut().heard();
        asked.program_status = program_status;
        asked
    }

    fn apply_pending_resize(&mut self) {
        if let Some(PendingResize { rows, cols, .. }) = self.pending_resize.take() {
            reflow(&mut self.copy, rows, cols);
        }
    }

    pub(crate) fn resize(&mut self, size: Cells) {
        let Some((rows, cols)) = dimensions(size) else { return };
        if self.copy.screen().size() == (rows, cols) {
            self.pending_resize = None;
            return;
        }
        match self.vt.is_ground() {
            true => reflow(&mut self.copy, rows, cols),
            false => {
                let waited = self.pending_resize.map_or(0, |pending| pending.waited);
                self.pending_resize = Some(PendingResize { rows, cols, waited });
            }
        }
    }
}

/// Tracks whether a VT byte stream is at ground (not mid-sequence), so a resize rebuild is
/// never injected between the chunks of one escape sequence or UTF-8 codepoint.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum VtState {
    #[default]
    Ground,
    Esc,
    EscIntermediate,
    Csi,
    Osc,
    Dcs,
    Str,
    StrEsc,
    Utf8(u8),
}

#[derive(Default, Clone, Copy)]
struct VtGround {
    state: VtState,
}

impl VtGround {
    fn is_ground(&self) -> bool {
        self.state == VtState::Ground
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.byte(byte);
        }
    }

    fn byte(&mut self, b: u8) {
        self.state = match self.state {
            VtState::Ground => match b {
                0x1b => VtState::Esc,
                0x00..=0x7f => VtState::Ground,
                0xc0..=0xdf => VtState::Utf8(1),
                0xe0..=0xef => VtState::Utf8(2),
                0xf0..=0xf7 => VtState::Utf8(3),
                _ => VtState::Ground,
            },
            VtState::Utf8(1) => match b {
                0x80..=0xbf => VtState::Ground,
                _ => {
                    self.state = VtState::Ground;
                    return self.byte(b);
                }
            },
            VtState::Utf8(remaining) => match b {
                0x80..=0xbf => VtState::Utf8(remaining - 1),
                _ => {
                    self.state = VtState::Ground;
                    return self.byte(b);
                }
            },
            VtState::Esc => return self.esc_char(b),
            VtState::EscIntermediate => match b {
                0x20..=0x2f => VtState::EscIntermediate,
                0x30..=0x7e => VtState::Ground,
                0x1b => VtState::Esc,
                0x18 | 0x1a => VtState::Ground,
                _ => VtState::EscIntermediate,
            },
            VtState::Csi => match b {
                0x40..=0x7e => VtState::Ground,
                0x1b => VtState::Esc,
                0x18 | 0x1a => VtState::Ground,
                _ => VtState::Csi,
            },
            VtState::Osc | VtState::Dcs | VtState::Str => match b {
                0x1b => VtState::StrEsc,
                0x18 | 0x1a => VtState::Ground,
                0x07 if self.state == VtState::Osc => VtState::Ground,
                _ => self.state,
            },
            VtState::StrEsc => match b {
                b'\\' => VtState::Ground,
                _ => return self.esc_char(b),
            },
        };
    }

    fn esc_char(&mut self, b: u8) {
        self.state = match b {
            b'[' => VtState::Csi,
            b']' => VtState::Osc,
            b'P' => VtState::Dcs,
            b'X' | b'^' | b'_' => VtState::Str,
            0x20..=0x2f => VtState::EscIntermediate,
            0x1b => VtState::Esc,
            0x18 | 0x1a => VtState::Ground,
            0x30..=0x7e => VtState::Ground,
            _ => VtState::Esc,
        };
    }
}

enum Glyph {
    Blank,
    Text { text: String, wide: bool },
}

impl Glyph {
    fn width(&self) -> u16 {
        match self {
            Self::Blank => 1,
            Self::Text { wide: true, .. } => 2,
            Self::Text { wide: false, .. } => 1,
        }
    }

    fn is_blank(&self) -> bool {
        matches!(self, Self::Blank)
    }
}

#[derive(Default)]
struct ReflowRow {
    glyphs: Vec<Glyph>,
    width: u16,
    wrapped: bool,
}

struct SourceRow {
    /// One entry per terminal column. A wide character occupies its first column;
    /// the continuation column is `None`.
    cells: Vec<Option<Glyph>>,
    wrapped: bool,
}

#[derive(Clone, Copy)]
struct CursorPos {
    row: usize,
    column: u16,
}

/// The columns of `source` that reflow must keep: up to the last non-blank cell.
/// Printed spaces in `vt100` have contents (`Glyph::Text`), so trailing `Glyph::Blank` cells on a
/// wrapped row are only unwritten padding (such as the gap before a wrapped wide character).
fn trimmed_columns(source: &SourceRow, cols: u16) -> u16 {
    let mut end = cols;
    while end > 0 && matches!(source.cells.get((end - 1) as usize), Some(Some(Glyph::Blank))) {
        end -= 1;
    }
    end
}

/// The column just past the last non-blank glyph in a reflowed row.
fn content_end(glyphs: &[Glyph]) -> u16 {
    let mut column = 0u16;
    let mut end = 0u16;
    for glyph in glyphs {
        let width = glyph.width();
        if !glyph.is_blank() {
            end = column + width;
        }
        column += width;
    }
    end
}

/// Records the cursor's destination the first time its cell is laid out.
fn record_cursor(slot: &mut Option<CursorPos>, row: usize, column: u16) {
    if slot.is_none() {
        *slot = Some(CursorPos { row, column });
    }
}

/// The glyph covering `column` in `row`, as `(start column, text)` to reprint there. Reprinting
/// the last cell after positioning at it restores `vt100`'s pending-wrap state (cursor flushed
/// past the right edge), which a plain cursor-positioning sequence would clear.
fn edge_glyph(rows: &[ReflowRow], row: usize, column: u16) -> Option<(u16, String)> {
    let mut start = 0u16;
    for glyph in &rows.get(row)?.glyphs {
        let width = glyph.width();
        if column < start + width {
            return Some(match glyph {
                Glyph::Blank => (start, " ".to_owned()),
                Glyph::Text { text, .. } => (start, text.clone()),
            });
        }
        start += width;
    }
    Some((column, " ".to_owned()))
}

fn is_default_styled(cell: &vt100::Cell) -> bool {
    cell.fgcolor() == Color::Default
        && cell.bgcolor() == Color::Default
        && !cell.bold()
        && !cell.dim()
        && !cell.italic()
        && !cell.underline()
        && !cell.inverse()
}

fn source_row(screen: &Screen, row: u16, old_rows: u16, cols: u16) -> SourceRow {
    let wrapped = screen.row_wrapped(row);
    let wide_follows = wrapped && row + 1 < old_rows && screen.cell(row + 1, 0).is_some_and(vt100::Cell::is_wide);
    let cells = (0..cols)
        .map(|col| match screen.cell(row, col) {
            Some(cell) if cell.is_wide_continuation() => None,
            // A wrapped row whose next row starts with a wide character and whose last cell is a
            // default-styled space is `vt100`'s "wide char wrapped early" padding signature.
            Some(cell) if wide_follows && col + 1 == cols && cell.contents() == " " && is_default_styled(cell) => {
                Some(Glyph::Blank)
            }
            Some(cell) if cell.is_wide() => Some(Glyph::Text { text: cell.contents().to_owned(), wide: true }),
            Some(cell) if cell.has_contents() => Some(Glyph::Text { text: cell.contents().to_owned(), wide: false }),
            // Erased-with-background cells are content (a colored bar), not blank space:
            // keep them so reflow does not collapse the row they fill.
            Some(cell) if !is_default_styled(cell) => Some(Glyph::Text { text: " ".to_owned(), wide: false }),
            _ => Some(Glyph::Blank),
        })
        .collect();
    SourceRow { cells, wrapped }
}

/// Reflows the host's mirror of a terminal the way real terminal emulators and ConPTY do.
///
/// `vt100`'s own resize only truncates or extends each row. ConPTY, however, reflows soft-wrapped
/// lines and asks the terminal for its cursor position after a resize; answering from a mirror
/// that did not reflow puts the cursor on the wrong row, so PSReadLine then redraws the input line
/// a row away from its prompt. Reflow soft-wrapped logical lines, keep blank tail rows deferred
/// (never pulling rows down from scrollback), and trim or pad the active area from the bottom like
/// a viewport-only ConPTY screen.
fn reflow(parser: &mut Parser<Listening>, rows: NonZeroU16, cols: NonZeroU16) {
    let (old_rows, old_cols) = {
        let (r, c) = parser.screen().size();
        (r.get(), c.get())
    };
    let (new_rows, new_cols) = (rows.get(), cols.get());
    // The alternate screen does not reflow (Ghostty and ConPTY both truncate it), and a
    // one-column grid cannot hold wide characters, so both keep `vt100`'s plain resize.
    if parser.screen().alternate_screen() || old_cols < 2 || new_cols < 2 {
        parser.set_size(rows, cols);
        return;
    }
    let (cursor_row, cursor_col) = parser.screen().cursor_position();
    let cursor_row = cursor_row.min(old_rows.saturating_sub(1));
    let cursor_pending = cursor_col >= old_cols;
    let pin_column =
        if cursor_pending { old_cols.saturating_sub(1) } else { cursor_col.min(old_cols.saturating_sub(1)) };

    let mut dst = vec![ReflowRow::default()];
    let mut cursor_pos: Option<CursorPos> = None;
    let mut deferred_blank_rows = 0usize;

    // Snapshot source rows only during a resize (unlike `VtGround`, which runs per output byte).
    let source: Vec<SourceRow> =
        (0..old_rows).map(|row| source_row(parser.screen(), row, old_rows, old_cols)).collect();

    for (row_index, mut source) in source.into_iter().enumerate() {
        let mut content_columns = trimmed_columns(&source, old_cols);

        if row_index as u16 == cursor_row {
            // Remember the empty cell under the cursor too, so it travels with its line on reflow.
            content_columns = content_columns.max((pin_column + 1).min(old_cols));
            if content_columns == 0 {
                content_columns = 1;
            }
        }

        if content_columns == 0 {
            // Defer blank rows so trailing blanks do not take space from the active area.
            // (Unlike a written line they only become real output rows when more content follows.)
            deferred_blank_rows += 1;
            continue;
        }

        for _ in 0..deferred_blank_rows {
            dst.push(ReflowRow::default());
        }
        deferred_blank_rows = 0;

        let mut x = 0u16;
        while x < content_columns {
            let Some(glyph) = source.cells[x as usize].take() else {
                x += 1;
                continue;
            };

            let width = glyph.width();
            if dst.last().expect("reflow row exists").width + width > new_cols {
                dst.last_mut().expect("reflow row exists").wrapped = true;
                dst.push(ReflowRow::default());
            }

            if row_index as u16 == cursor_row && pin_column >= x && pin_column < x + width {
                let row = dst.len() - 1;
                record_cursor(&mut cursor_pos, row, dst[row].width + (pin_column - x));
            }

            let last = dst.last_mut().expect("reflow row exists");
            last.glyphs.push(glyph);
            last.width += width;
            x += width;
        }

        if !source.wrapped {
            deferred_blank_rows += 1;
        }
    }

    // If the cursor was on a continuation/blank cell that wasn't visited, pin it to the current
    // row's end rather than dropping it.
    let CursorPos { row: mut cursor_row, column: mut cursor_col } = cursor_pos.unwrap_or_else(|| {
        let row = dst.len().saturating_sub(1);
        CursorPos { row, column: dst.get(row).map_or(0, |row| row.width.min(new_cols.saturating_sub(1))) }
    });
    // A cursor flushed past the old right edge stays flushed only if reflow still lands it on
    // the new right edge; otherwise it advances one cell instead of wrapping on the next print.
    let mut pending_at_edge = cursor_pending && cursor_col == new_cols.saturating_sub(1);
    if cursor_pending && cursor_col < new_cols.saturating_sub(1) {
        cursor_col += 1;
    }

    let total = dst.len();
    let dropped_rows = total.saturating_sub(new_rows as usize);
    if dropped_rows > 0 {
        dst.drain(..dropped_rows);
    }
    if cursor_row < dropped_rows {
        // The cursor's row was discarded with the top of the viewport; keep its column.
        cursor_row = 0;
        pending_at_edge = false;
    } else {
        cursor_row -= dropped_rows;
    }
    cursor_col = cursor_col.min(new_cols.saturating_sub(1));

    // Rebuild the mirror's screen at the new size from the reflowed rows. Writing wrapped rows
    // naturally at the new width preserves the wrap flags for the next resize.
    let mut stream = String::from("\x1b[0m\x1b[2J\x1b[H");
    let mut previous_wrapped = false;
    for (index, row) in dst.iter().enumerate() {
        let limit = if row.wrapped { row.width } else { content_end(&row.glyphs) };
        let mut text = String::new();
        let mut col = 0u16;
        let mut blank_run = 0u16;
        for glyph in &row.glyphs {
            if col >= limit {
                break;
            }
            match glyph {
                Glyph::Blank => {
                    blank_run += 1;
                    col += 1;
                }
                Glyph::Text { text: part, .. } => {
                    if blank_run > 0 {
                        if text.is_empty() && previous_wrapped {
                            // CUF does not wrap from pending-wrap: force the wrap onto this row
                            // first, then clear the temporary space before advancing.
                            text.push_str(" \r\x1b[K");
                        }
                        let _ = write!(text, "\x1b[{blank_run}C");
                        blank_run = 0;
                    }
                    text.push_str(part);
                    col += glyph.width();
                }
            }
        }
        if blank_run > 0 {
            if text.is_empty() && previous_wrapped {
                text.push_str(" \r\x1b[K");
            }
            if row.wrapped {
                // CUF clamps at the right margin without setting pending-wrap, so emit real spaces
                // to reach the edge; they sit in the middle of a logical line so keeping them
                // preserves both `row_wrapped` and their column width on subsequent resizes.
                for _ in 0..blank_run {
                    text.push(' ');
                }
            } else {
                let _ = write!(text, "\x1b[{blank_run}C");
            }
        }
        if row.wrapped && col < new_cols {
            // `vt100` only sets `row_wrapped` when wrapping from the right edge (pending wrap),
            // not when a wide character wraps early from `new_cols - 1`. Pad to the edge so the
            // next row wraps; `source_row` recognizes this padding signature on the next resize.
            for _ in 0..(new_cols - col) {
                text.push(' ');
            }
        }
        if text.is_empty() && previous_wrapped {
            // Force vt100 to set the wrap flag on the previous row, then erase the space so it
            // stays blank on subsequent resizes.
            text.push_str(" \r\x1b[K");
        }
        stream.push_str(&text);
        if !row.wrapped && index + 1 < dst.len() {
            stream.push_str("\r\n");
        }
        previous_wrapped = row.wrapped;
    }
    match pending_at_edge.then(|| edge_glyph(&dst, cursor_row, cursor_col)).flatten() {
        // Reprint the edge cell so the mirror keeps its pending-wrap state; a plain
        // cursor-positioning sequence would clear it and the next character would
        // overwrite the last cell instead of wrapping.
        Some((column, text)) => {
            let _ = write!(stream, "\x1b[{};{}H", cursor_row + 1, column + 1);
            stream.push_str(&text);
        }
        None => {
            let _ = write!(stream, "\x1b[{};{}H", cursor_row + 1, cursor_col + 1);
        }
    }

    parser.set_size(rows, cols);
    parser.process(stream.as_bytes());
}

fn dimensions(size: Cells) -> Option<(NonZeroU16, NonZeroU16)> {
    Some((NonZeroU16::new(size.rows)?, NonZeroU16::new(size.cols)?))
}

/// What the copy heard asked of it since it was last heard, and the one mode it does not keep
/// itself.
struct Listening {
    asked: Asked,
    /// Each grapheme cluster takes the cells of one character (mode 2027), as the devices' emulator,
    /// ghostty, draws it unless the program says otherwise.
    clusters: bool,
}

impl Default for Listening {
    fn default() -> Self {
        Self { asked: Asked::default(), clusters: true }
    }
}

/// What Icebow says it is: a VT220 with ANSI colors (DA1), of version 10 (DA2).
const PRIMARY: &str = "\x1b[?62;22c";
const SECONDARY: &str = "\x1b[>1;10;0c";
const CLUSTERS: u16 = 2027;

impl Callbacks for Listening {
    fn unhandled_csi(&mut self, screen: &mut Screen, i1: Option<u8>, i2: Option<u8>, params: &[&[u16]], c: char) {
        let sets = i1 == Some(b'?') && i2.is_none() && matches!(c, 'h' | 'l');
        if sets && params.iter().any(|param| param.first() == Some(&CLUSTERS)) {
            self.clusters = c == 'h';
            return;
        }
        let first = params.first().and_then(|param| param.first()).copied().unwrap_or(0);
        let answer = match (i1, i2, c, first) {
            (None, None, 'c', 0) => PRIMARY.to_owned(),
            (Some(b'>'), None, 'c', 0) => SECONDARY.to_owned(),
            (None, None, 'n', 5) => "\x1b[0n".to_owned(),
            (None, None, 'n', 6) => {
                let (row, col) = cursor(screen);
                format!("\x1b[{row};{col}R")
            }
            (Some(b'?'), None, 'n', 6) => {
                let (row, col) = cursor(screen);
                format!("\x1b[?{row};{col};1R")
            }
            (Some(b'?'), Some(b'$'), 'p', mode) => format!("\x1b[?{mode};{}$y", self.mode(screen, mode)),
            (Some(b'$'), None, 'p', mode) => format!("\x1b[{mode};0$y"),
            (None, None, 't', 18) => {
                let (rows, cols) = screen.size();
                format!("\x1b[8;{rows};{cols}t")
            }
            _ => return,
        };
        self.asked.answers.extend_from_slice(answer.as_bytes());
    }

    /// A copy (OSC 52). Reading the clipboard is never answered: what a device copied stays its own.
    fn copy_to_clipboard(&mut self, _: &mut Screen, _selection: &[u8], data: &[u8]) {
        if let Some(text) = copied(data) {
            self.asked.copied = Some(text);
        }
    }

    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        if let Some(folder) = whereabouts::folder_said(params) {
            self.asked.folder = Some(folder);
        }
    }
}

/// Where the cursor is, from 1, on the screen's last column while it waits to wrap.
fn cursor(screen: &Screen) -> (u16, u16) {
    let (row, col) = screen.cursor_position();
    let last = screen.size().1.get() - 1;
    (row + 1, col.min(last) + 1)
}

impl Listening {
    /// An answer to what was asked where the copy stopped reading, after those asked before it.
    fn answered(&mut self, answer: &[u8]) {
        self.asked.answers.extend_from_slice(answer);
    }

    /// What was asked since it was last heard.
    fn heard(&mut self) -> Asked {
        std::mem::take(&mut self.asked)
    }

    /// What DECRQM says of private mode `mode`: set (1), reset (2), or not one the devices show (0).
    fn mode(&self, screen: &Screen, mode: u16) -> u8 {
        let set = match mode {
            1 => screen.application_cursor(),
            25 => !screen.hide_cursor(),
            47 | 1049 => screen.alternate_screen(),
            2004 => screen.bracketed_paste(),
            CLUSTERS => self.clusters,
            _ => return 0,
        };
        if set { 1 } else { 2 }
    }
}

/// The most text a program copies at once: what one frame carries, however its text is escaped.
const MOST_COPIED: usize = MAX_FRAME / 8;

/// The text an OSC 52 copies, from its base64 (padded or not): `None` when it copies nothing, which
/// would empty the clipboard, or more than [`MOST_COPIED`].
fn copied(data: &[u8]) -> Option<String> {
    if data.is_empty() || data.len() > MOST_COPIED.div_ceil(3) * 4 {
        return None;
    }
    let mut text = String::from_utf8(data.to_vec()).ok()?;
    while !text.len().is_multiple_of(4) {
        text.push('=');
    }
    let bytes = Bytes::from_base64(&text)?.0;
    (!bytes.is_empty() && bytes.len() <= MOST_COPIED).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// The requests for terminfo capabilities (`DCS + q names ST`) and OSC 7501 program status
/// updates in what a program prints, which `vt100::Parser` does not expose.
#[derive(Default)]
struct Capabilities {
    parser: vte::Parser,
    /// The names of the request being read, `None` outside one.
    names: Option<Vec<u8>>,
    /// The answer to the request read last, until it is taken.
    answer: Option<Vec<u8>>,
    /// Active OSC 7501 status records (`""` = root program, non-empty = child sub-record).
    status_records: Vec<(String, ProgramStatus)>,
    /// Last resolved OSC 7501 status, used to emit changes only when the effective state shifts.
    last_status: Option<ProgramStatus>,
    /// Pending OSC 7501 status change since the previous read.
    status_update: Option<Option<ProgramStatus>>,
}

impl Capabilities {
    /// Reads `printed` up to the end of the next request in it: how much it read, the answer
    /// to the request it ended with (if any), and any OSC 7501 status change observed.
    fn read(&mut self, printed: &[u8]) -> (usize, Option<Vec<u8>>, Option<Option<ProgramStatus>>) {
        let mut parser = std::mem::take(&mut self.parser);
        let read = parser.advance_until_terminated(self, printed);
        self.parser = parser;
        (read, self.answer.take(), self.status_update.take())
    }

    fn apply_osc7501(&mut self, params: &[&[u8]]) {
        let Some(parsed) = parse_osc7501(params) else {
            return;
        };
        match parsed {
            Osc7501Event::Clear { id } => {
                if id.is_empty() {
                    self.status_records.clear();
                } else {
                    self.status_records.retain(|(existing, _)| existing != &id);
                }
            }
            Osc7501Event::Set { id, status } => {
                if id.is_empty() && status.state == "done" {
                    self.status_records.clear();
                } else {
                    self.status_records.retain(|(existing, _)| existing != &id);
                }
                if self.status_records.len() >= MAX_OSC7501_RECORDS {
                    self.status_records.remove(0);
                }
                self.status_records.push((id, status));
            }
        }
        let resolved = resolve_osc7501(&self.status_records);
        if resolved != self.last_status {
            self.last_status = resolved.clone();
            self.status_update = Some(resolved);
        }
    }
}

/// The longest request heard whole.
const MOST_NAMES: usize = 1024;
const MAX_OSC7501_BYTES: usize = 2048;
const MAX_OSC7501_RECORDS: usize = 16;
const MAX_OSC7501_KIND_CHARS: usize = 48;
const MAX_OSC7501_DETAIL_CHARS: usize = 240;

enum Osc7501Event {
    Clear { id: String },
    Set { id: String, status: ProgramStatus },
}

const OSC7501_KEYS: &[&str] = &["id=", "state=", "kind=", "detail=", "msg=", "message=", "title=", "app=", "progress="];

fn split_osc7501_fields(segment: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut start = 0;
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let rest = &segment[i + 1..];
            if OSC7501_KEYS.iter().any(|k| rest.get(..k.len()).is_some_and(|p| p.eq_ignore_ascii_case(k))) {
                fields.push(&segment[start..i]);
                start = i + 1;
            }
        }
        i += 1;
    }
    fields.push(&segment[start..]);
    fields
}

fn percent_decode_clean(raw: &str, max_chars: usize) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            decoded.push(val);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let text = String::from_utf8_lossy(&decoded);
    let cleaned: String =
        text.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(max_chars).collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn parse_osc7501(params: &[&[u8]]) -> Option<Osc7501Event> {
    if params.len() < 2 {
        return None;
    }
    let total: usize = params[1..].iter().map(|p| p.len()).sum();
    if total == 0 || total > MAX_OSC7501_BYTES {
        return None;
    }
    let mut id = String::new();
    let mut state: Option<String> = None;
    let mut kind: Option<String> = None;
    let mut detail: Option<String> = None;
    let mut msg: Option<String> = None;
    let mut title: Option<String> = None;

    for raw_param in &params[1..] {
        let Ok(segment) = std::str::from_utf8(raw_param) else { return None };
        for field in split_osc7501_fields(segment) {
            let Some((k, v)) = field.split_once('=') else { continue };
            match k.trim().to_ascii_lowercase().as_str() {
                "id" => {
                    id = percent_decode_clean(v, 64).unwrap_or_default();
                }
                "state" => {
                    state = percent_decode_clean(v, 32).map(|s| s.to_ascii_lowercase());
                }
                "kind" => {
                    kind = percent_decode_clean(v, MAX_OSC7501_KIND_CHARS).map(|s| s.to_ascii_lowercase());
                }
                "detail" => {
                    detail = percent_decode_clean(v, MAX_OSC7501_DETAIL_CHARS);
                }
                "msg" | "message" => {
                    msg = percent_decode_clean(v, MAX_OSC7501_DETAIL_CHARS);
                }
                "title" => {
                    title = percent_decode_clean(v, MAX_OSC7501_DETAIL_CHARS);
                }
                _ => {}
            }
        }
    }

    let state = state?;
    match state.as_str() {
        "idle" | "clear" => Some(Osc7501Event::Clear { id }),
        "working" | "blocked" | "done" | "error" => {
            Some(Osc7501Event::Set { id, status: ProgramStatus { state, kind, detail: detail.or(msg).or(title) } })
        }
        _ => None,
    }
}

fn resolve_osc7501(records: &[(String, ProgramStatus)]) -> Option<ProgramStatus> {
    let root = records.iter().find(|(id, _)| id.is_empty()).map(|(_, s)| s);
    if root.is_some_and(|s| s.state == "done") {
        return root.cloned();
    }
    let pick = |target: &str| {
        records
            .iter()
            .find(|(id, s)| id.is_empty() && s.state == target)
            .or_else(|| records.iter().rev().find(|(_, s)| s.state == target))
            .map(|(_, s)| s)
    };
    pick("blocked")
        .or_else(|| pick("error"))
        .or_else(|| pick("working"))
        .or(root)
        .or_else(|| records.first().map(|(_, s)| s))
        .cloned()
}

/// How a program copies with this terminal, as terminfo writes it (`Ms`): OSC 52.
const COPIES: &str = r"\E]52;%p1%s;%p2%s\007";

impl vte::Perform for Capabilities {
    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if params.first() == Some(&b"7501".as_slice()) {
            self.apply_osc7501(params);
        }
    }

    fn hook(&mut self, _: &vte::Params, intermediates: &[u8], _: bool, action: char) {
        self.names = (intermediates == b"+" && action == 'q').then(Vec::new);
    }

    fn put(&mut self, byte: u8) {
        if !(byte.is_ascii_hexdigit() || byte == b';') {
            self.names = None;
            return;
        }
        if let Some(names) = self.names.as_mut() {
            if names.len() < MOST_NAMES {
                names.push(byte);
            } else {
                self.names = None;
            }
        }
    }

    fn unhook(&mut self) {
        if let Some(names) = self.names.take()
            && !names.is_empty()
            && let Some(parts) = names.split(|byte| *byte == b';').map(capability).collect::<Option<Vec<Vec<u8>>>>()
        {
            self.answer = Some(parts.into_iter().flatten().collect());
        }
    }

    /// Stops the read at the end of a request, for its answer to go after those asked before it.
    fn terminated(&self) -> bool {
        self.answer.is_some()
    }
}

/// The answer for the capability named `hex`: its value, or that the terminal has none by that name.
fn capability(hex: &[u8]) -> Option<Vec<u8>> {
    let decoded = unhex(hex)?;
    let name = std::str::from_utf8(hex).ok()?;
    let answer = match decoded.as_slice() {
        b"Ms" => format!("\x1bP1+r{name}={}\x1b\\", to_hex(COPIES.as_bytes())),
        _ => format!("\x1bP0+r{name}\x1b\\"),
    };
    Some(answer.into_bytes())
}

fn unhex(hex: &[u8]) -> Option<Vec<u8>> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    hex.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(size: (u16, u16), printed: &str) -> Asked {
        Asks::new(Cells { cols: size.0, rows: size.1 }).heard(printed.as_bytes())
    }

    fn answers(size: (u16, u16), printed: &str) -> String {
        String::from_utf8(heard(size, printed).answers).unwrap()
    }

    #[test]
    fn what_the_terminal_is_and_how_big_is_answered() {
        assert_eq!(answers((80, 24), "\x1b[c\x1b[0c"), [PRIMARY, PRIMARY].concat());
        assert_eq!(answers((80, 24), "\x1b[>c"), SECONDARY);
        assert_eq!(answers((80, 24), "\x1b[5n"), "\x1b[0n");
        assert_eq!(answers((100, 30), "\x1b[18t"), "\x1b[8;30;100t");
    }

    #[test]
    fn the_cursor_is_where_the_program_put_it_at_the_size_it_was_given() {
        assert_eq!(answers((80, 24), "prompt $ \x1b[6n"), "\x1b[1;10R");
        assert_eq!(answers((80, 24), "\x1b[5;7H\x1b[?6n"), "\x1b[?5;7;1R");
        // Text as wide as the screen leaves the cursor on its last column until more wraps.
        assert_eq!(answers((10, 3), "0123456789\x1b[6n"), "\x1b[1;10R");
        let mut copy = Asks::new(Cells { cols: 10, rows: 3 });
        copy.resize(Cells { cols: 4, rows: 3 });
        assert_eq!(copy.heard(b"abcdef\x1b[6n").answers, b"\x1b[2;3R");
    }

    #[test]
    fn cursor_report_after_resize_follows_reflowed_prompt_lines() {
        let mut asks = Asks::new(Cells { cols: 54, rows: 8 });
        let prompt = "PS C:\\Users\\Rocky\\.icebow\\worktrees\\w-efn4yc\\Icebow> e:";
        let input = "PS E:\\> cd projects\\Icebow";
        assert_eq!(prompt.len(), 55);
        assert_eq!(input.len(), 26);
        asks.heard(format!("{prompt}\r\n{input}").as_bytes());

        // Widening from 54 to 55 columns unwraps the prompt line, so the input row moves up one.
        asks.resize(Cells { cols: 55, rows: 8 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;27R");
    }

    #[test]
    fn cursor_report_after_narrowing_wraps_and_keeps_bottom_viewport() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard(b"0123456789");
        asks.resize(Cells { cols: 5, rows: 4 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;5R");
    }

    #[test]
    fn growing_rows_keeps_content_anchored_at_the_top() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 2 });
        // Scrolls one row off the top; vt100's non-reflow height growth would inject a blank row
        // at the top here and shift the cursor down with it.
        asks.heard(b"a\r\nb\r\nc");
        asks.resize(Cells { cols: 10, rows: 4 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;2R");
    }

    #[test]
    fn pending_wrap_survives_a_rows_only_resize() {
        let mut asks = Asks::new(Cells { cols: 5, rows: 2 });
        asks.heard(b"12345");
        asks.resize(Cells { cols: 5, rows: 3 });
        // The next character still wraps instead of overwriting the flushed last cell.
        asks.heard(b"6");
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;2R");
    }

    #[test]
    fn a_query_split_across_a_resize_is_answered_whole_before_the_reflow() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard(b"0123456789\x1b[6");
        asks.resize(Cells { cols: 5, rows: 4 });
        // Completing the split query answers at the old size, then the deferred reflow applies.
        assert_eq!(asks.heard(b"n").answers, b"\x1b[1;10R");
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;5R");
    }

    #[test]
    fn a_copy_split_across_a_resize_still_copies() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard(b"\x1b]52;c;aGk");
        asks.resize(Cells { cols: 5, rows: 4 });
        assert_eq!(asks.heard(b"=\x07").copied.as_deref(), Some("hi"));
    }

    #[test]
    fn styled_blank_cells_reflow_like_content() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        // "ab" followed by a background-erased rest of line, then "cd" on the next row.
        asks.heard(b"ab\x1b[41m\x1b[K\r\n\x1b[0mcd");
        asks.resize(Cells { cols: 5, rows: 4 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[3;3R");
    }

    #[test]
    fn wide_characters_reflow_by_cells() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard("ab\u{4e2d}cd".as_bytes());
        asks.resize(Cells { cols: 4, rows: 4 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;3R");
    }

    #[test]
    fn wide_char_pending_wrap_and_continuation_cursor_reflow_accurately() {
        // Pending wrap right after a wide character at the right edge, widened 4 -> 6.
        let mut asks = Asks::new(Cells { cols: 4, rows: 3 });
        asks.heard("ab\u{4e2d}".as_bytes());
        asks.resize(Cells { cols: 6, rows: 3 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[1;5R");

        // Same wide character at the right edge keeps pending wrap across a rows-only resize.
        let mut rows_only = Asks::new(Cells { cols: 4, rows: 2 });
        rows_only.heard("ab\u{4e2d}".as_bytes());
        rows_only.resize(Cells { cols: 4, rows: 3 });
        rows_only.heard(b"x");
        assert_eq!(rows_only.heard(b"\x1b[6n").answers, b"\x1b[2;2R");

        // Explicit cursor on the continuation column of a wide char with content below it.
        let mut cont = Asks::new(Cells { cols: 4, rows: 3 });
        cont.heard("ab\u{4e2d}\r\nhello\x1b[1;4H".as_bytes());
        cont.resize(Cells { cols: 6, rows: 3 });
        assert_eq!(cont.heard(b"\x1b[6n").answers, b"\x1b[1;4R");
    }

    #[test]
    fn repeated_resize_across_odd_width_wide_char_inserts_no_phantom_space() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard("abcd\u{4e2d}".as_bytes());
        asks.resize(Cells { cols: 5, rows: 4 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[2;3R");
        asks.resize(Cells { cols: 10, rows: 4 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[1;7R");
    }

    #[test]
    fn blank_run_at_wrap_boundary_keeps_rows() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard(b"abc\x1b[4Cxyz");
        asks.resize(Cells { cols: 5, rows: 4 });
        let rows: Vec<String> = asks.copy.screen().rows(0, 5).collect();
        assert_eq!(rows[..2], ["abc  ".to_owned(), "  xyz".to_owned()]);
        assert!(asks.copy.screen().row_wrapped(0));
        asks.resize(Cells { cols: 10, rows: 4 });
        let rows: Vec<String> = asks.copy.screen().rows(0, 10).collect();
        assert_eq!(rows[0], "abc    xyz");
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[1;10R");
    }

    #[test]
    fn wide_wrap_pad_survives_output_between_resizes() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard("abcd\u{4e2d}".as_bytes());
        asks.resize(Cells { cols: 5, rows: 4 });
        asks.heard(b"\r\n$ ");
        asks.resize(Cells { cols: 10, rows: 4 });
        let rows: Vec<String> = asks.copy.screen().rows(0, 10).collect();
        assert_eq!(rows[0], "abcd\u{4e2d}");
    }

    #[test]
    fn deferred_resize_applies_after_budget_on_unterminated_sequence() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard(b"\x1b]0;unterminated");
        asks.resize(Cells { cols: 5, rows: 4 });
        // Still deferred while under budget.
        asks.heard(b"still-osc");
        assert_eq!(asks.copy.screen().size().1.get(), 10);
        // Crossing MAX_DEFERRED_RESIZE_BYTES applies the resize anyway so the mirror cannot wedge.
        asks.heard(&vec![b'a'; MAX_DEFERRED_RESIZE_BYTES]);
        assert_eq!(asks.copy.screen().size().1.get(), 5);
    }

    #[test]
    fn cursor_in_dropped_rows_keeps_its_column_on_height_shrink() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 4 });
        asks.heard(b"a\r\nb\r\nc\r\nd\x1b[2;4H");
        asks.resize(Cells { cols: 10, rows: 2 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[1;4R");
    }

    #[test]
    fn alternate_screen_resize_keeps_plain_truncation() {
        let mut asks = Asks::new(Cells { cols: 10, rows: 2 });
        asks.heard(b"\x1b[?1049hhello");
        asks.resize(Cells { cols: 5, rows: 2 });
        assert_eq!(asks.heard(b"\x1b[6n").answers, b"\x1b[1;5R");
    }

    #[test]
    fn a_mode_is_reported_set_reset_or_unknown() {
        let asks = "\x1b[?2004$p\x1b[?2004h\x1b[?2004$p\x1b[?1049h\x1b[?1049$p\x1b[?2026$p\x1b[4$p";
        assert_eq!(answers((80, 24), asks), "\x1b[?2004;2$y\x1b[?2004;1$y\x1b[?1049;1$y\x1b[?2026;0$y\x1b[4;0$y");
        // Grapheme clusters are one character each, as the devices draw them, until the program says.
        let clusters = "\x1b[?2027$p\x1b[?2004;2027l\x1b[?2027$p\x1b[?2027h\x1b[?2027$p";
        assert_eq!(answers((80, 24), clusters), "\x1b[?2027;1$y\x1b[?2027;2$y\x1b[?2027;1$y");
    }

    #[test]
    fn what_no_device_does_goes_unanswered() {
        // Kitty's keyboard, the background's color, reading the clipboard, the terminal's name: a
        // program that asks learns it has none of them from the answer to the DA1 it asks with them.
        let asks = "\x1b[?u\x1b]11;?\x1b\\\x1b]52;c;?\x07\x1b[>q\x1b[c";
        assert_eq!(heard((80, 24), asks), Asked { answers: PRIMARY.into(), ..Asked::default() });
    }

    #[test]
    fn a_question_split_across_reads_is_answered_once_whole() {
        let mut copy = Asks::new(Cells { cols: 80, rows: 24 });
        assert!(copy.heard(b"ok\x1b[").answers.is_empty());
        assert_eq!(copy.heard(b"6n").answers, b"\x1b[1;3R");
        assert!(copy.heard(b"").answers.is_empty(), "each question is answered once");
    }

    #[test]
    fn a_copy_is_heard_as_its_text() {
        let copied = |printed: &str| heard((80, 24), printed).copied;
        // `cargo test`, ended by BEL or ST, padded or not; the last of two.
        assert_eq!(copied("\x1b]52;c;Y2FyZ28gdGVzdA==\x07").as_deref(), Some("cargo test"));
        assert_eq!(copied("\x1b]52;c;Y2FyZ28gdGVzdA\x1b\\").as_deref(), Some("cargo test"));
        assert_eq!(copied("\x1b]52;c;Zmlyc3Q=\x07\x1b]52;p;c2Vjb25k\x07").as_deref(), Some("second"));
        // Nothing, which would empty the clipboard; what is not base64; more than a frame carries.
        assert_eq!(copied("\x1b]52;c;\x07"), None);
        assert_eq!(copied("\x1b]52;c;Y\x07"), None);
        let long = Bytes(vec![b'x'; MOST_COPIED + 1]).base64();
        assert_eq!(copied(&format!("\x1b]52;c;{long}\x07")), None);
    }

    #[test]
    fn a_capability_is_answered_in_its_place_among_the_answers() {
        let copies = "\x1bP1+r4d73=5C455D35323B25703125733B25703225735C303037\x1b\\";
        // nvim asks whether it can copy (Ms), then DA1, and takes an answer after DA1's as a no.
        assert_eq!(answers((80, 24), "\x1bP+q4d73\x1b\\\x1b[c"), [copies, PRIMARY].concat());
        assert_eq!(answers((80, 24), "\x1b[c\x1bP+q4d73\x1b\\"), [PRIMARY, copies].concat());
        // A name it does not know, among two asked at once.
        assert_eq!(answers((80, 24), "\x1bP+q544e;4d73\x1b\\"), ["\x1bP0+r544e\x1b\\", copies].concat());
        let mut copy = Asks::new(Cells { cols: 80, rows: 24 });
        assert!(copy.heard(b"\x1bP+q4d").answers.is_empty());
        assert_eq!(String::from_utf8(copy.heard(b"73\x1b\\\x1b[c").answers).unwrap(), [copies, PRIMARY].concat());
    }

    #[test]
    fn malformed_or_hostile_capability_requests_never_echo_non_hex_bytes() {
        for hostile in [
            "\x1bP+qrm -rf /\n\x1b\\",
            "\x1bP+q4d73\nid\n\x1b\\",
            "\x1bP+q4d7\x1b\\",
            "\x1bP+q\x1b\\",
            "\x1bP+q4d73;;\x1b\\",
            "\x1bP+q4d73;not_hex!\x1b\\",
        ] {
            assert_eq!(answers((80, 24), hostile), "", "must not echo hostile XTGETTCAP: {hostile:?}");
        }
        let overlong = format!("\x1bP+q{}\x1b\\", "41".repeat(MOST_NAMES));
        assert_eq!(answers((80, 24), &overlong), "");
    }

    #[test]
    fn osc_7501_parses_colon_semicolon_split_chunks_and_multi_record_precedence() {
        let mut copy = Asks::new(Cells { cols: 80, rows: 24 });

        // Colon-separated spec format with percent-encoding and unencoded colon in msg.
        let got = copy.heard(b"\x1b]7501;state=working:msg=Compiling%20crate: step 1\x07");
        assert_eq!(
            got.program_status,
            Some(Some(ProgramStatus {
                state: "working".into(),
                kind: None,
                detail: Some("Compiling crate: step 1".into()),
            }))
        );

        // Child `error` elevates over root `working`, split across two reads.
        assert_eq!(copy.heard(b"\x1b]7501;id=tool/1;state=err").program_status, None);
        let got = copy.heard(b"or;detail=Exit%20101\x1b\\");
        assert_eq!(
            got.program_status,
            Some(Some(ProgramStatus { state: "error".into(), kind: None, detail: Some("Exit 101".into()) }))
        );

        // Child `blocked` elevates over child `error`.
        let got = copy.heard(b"\x1b]7501;id=tool/2:state=blocked:kind=permission:title=Allow%20rm%3F\x07");
        assert_eq!(
            got.program_status,
            Some(Some(ProgramStatus {
                state: "blocked".into(),
                kind: Some("permission".into()),
                detail: Some("Allow rm?".into()),
            }))
        );

        // Root `done` clears stale child records and surfaces `done`.
        let got = copy.heard(b"\x1b]7501;state=done:msg=All%20passed\x07");
        assert_eq!(
            got.program_status,
            Some(Some(ProgramStatus { state: "done".into(), kind: None, detail: Some("All passed".into()) }))
        );

        // Repeated identical status emits no redundant change; `clear`/`idle` resets to `None`.
        assert_eq!(copy.heard(b"\x1b]7501;state=done:msg=All%20passed\x07").program_status, None);
        assert_eq!(copy.heard(b"\x1b]7501;state=idle\x07").program_status, Some(None));
        assert_eq!(copy.heard(b"\x1b]7501;state=clear\x07").program_status, None);

        // Hostile / overlong / unknown states are safely ignored and control chars stripped.
        let overlong = format!("\x1b]7501;state=working:msg={}\x07", "a".repeat(MAX_OSC7501_BYTES + 10));
        assert_eq!(copy.heard(overlong.as_bytes()).program_status, None);
        assert_eq!(copy.heard(b"\x1b]7501;state=bogus\x07").program_status, None);
        let got = copy.heard(b"\x1b]7501;state=error:msg=bad%00%07%1bline\x07");
        assert_eq!(
            got.program_status,
            Some(Some(ProgramStatus { state: "error".into(), kind: None, detail: Some("badline".into()) }))
        );
    }
}
