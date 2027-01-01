use vte::{Params, Parser, Perform};

const MOST_LINES: usize = 80;
const MOST_CHARS: usize = 8 * 1024;
/// How many lines a page holds at least, once more were printed: more than are ever shown.
const PAGE_LINES: usize = 4096;
const ALTERNATE: [u16; 3] = [47, 1047, 1049];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Printed {
    pub text: String,
    pub cut: bool,
}

pub(crate) fn printed(bytes: &[u8], rows: u16) -> Printed {
    printed_tail(bytes, rows, MOST_LINES, MOST_CHARS)
}

pub(crate) fn printed_tail(bytes: &[u8], rows: u16, max_lines: usize, max_chars: usize) -> Printed {
    let mut page = Page { rows: usize::from(rows.max(1)), ..Page::default() };
    Parser::new().advance(&mut page, bytes);
    page.kept(max_lines.max(1), max_chars.max(1))
}

#[derive(Default)]
struct Page {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    lowest: usize,
    rows: usize,
    away: bool,
}

impl Page {
    fn top(&self) -> usize {
        (self.lowest + 1).saturating_sub(self.rows)
    }

    fn bottom(&self) -> usize {
        self.top() + self.rows - 1
    }

    /// Goes to `row`, at most to the last of the screen.
    fn go_to(&mut self, row: usize) {
        self.row = row.min(self.bottom().max(self.row));
        self.lowest = self.lowest.max(self.row);
    }

    /// Goes to the next line, which scrolls the screen up from its last one.
    fn feed(&mut self) {
        self.row += 1;
        self.lowest = self.lowest.max(self.row);
        // The first lines go many at a time, as the others move for it.
        if self.row >= 2 * PAGE_LINES {
            self.lines.drain(..PAGE_LINES.min(self.lines.len()));
            self.row -= PAGE_LINES;
            self.lowest -= PAGE_LINES;
        }
    }

    fn set_col(&mut self, col: usize) {
        self.col = col.min(MOST_CHARS + 1024);
    }

    fn line(&mut self) -> &mut Vec<char> {
        if self.lines.len() <= self.row {
            self.lines.resize_with(self.row + 1, Vec::new);
        }
        &mut self.lines[self.row]
    }

    fn erase(&mut self, how: usize) {
        let col = self.col;
        let line = self.line();
        match how {
            0 => line.truncate(col),
            1 => line.iter_mut().take(col + 1).for_each(|cell| *cell = ' '),
            2 => line.clear(),
            _ => {}
        }
    }

    /// Clears the screen below the cursor, above it or all of it, or what scrolled out of it.
    fn clear(&mut self, how: usize) {
        let (top, row) = (self.top().min(self.lines.len()), self.row.min(self.lines.len()));
        match how {
            0 => {
                self.erase(0);
                self.lines.truncate(self.row + 1);
            }
            1 => {
                self.lines[top.min(row)..row].iter_mut().for_each(Vec::clear);
                self.erase(1);
            }
            2 => self.lines[top..].iter_mut().for_each(Vec::clear),
            3 => self.lines[..top].iter_mut().for_each(Vec::clear),
            _ => {}
        }
    }

    fn kept(self, max_lines: usize, max_chars: usize) -> Printed {
        let lines: Vec<String> =
            self.lines.iter().map(|line| line.iter().collect::<String>().trim_end().to_owned()).collect();
        let first = lines.iter().position(|line| !line.is_empty()).unwrap_or(lines.len());
        let last = lines.iter().rposition(|line| !line.is_empty()).map_or(first, |at| at + 1);
        let shown = &lines[first..last];
        let mut cut = shown.len() > max_lines;
        let mut text = shown[shown.len().saturating_sub(max_lines)..].join("\n");
        if text.len() > max_chars {
            let mut from = text.len() - max_chars;
            while !text.is_char_boundary(from) {
                from += 1;
            }
            let from = text[from..].find('\n').map_or(from, |at| from + at + 1);
            text.drain(..from);
            cut = true;
        }
        Printed { text, cut }
    }
}

impl Perform for Page {
    fn print(&mut self, c: char) {
        if self.away {
            return;
        }
        let col = self.col;
        let line = self.line();
        if line.len() < col {
            line.resize(col, ' ');
        }
        match line.get_mut(col) {
            Some(cell) => *cell = c,
            None => line.push(c),
        }
        self.set_col(self.col + 1);
    }

    fn execute(&mut self, byte: u8) {
        if self.away {
            return;
        }
        match byte {
            b'\n' | 0x0b | 0x0c => self.feed(),
            b'\r' => self.col = 0,
            0x08 => self.col = self.col.saturating_sub(1),
            b'\t' => self.set_col((self.col / 8 + 1) * 8),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        let mut values = params.iter().map(|param| param.first().copied().unwrap_or(0));
        if intermediates == b"?" && matches!(action, 'h' | 'l') {
            if values.any(|mode| ALTERNATE.contains(&mode)) {
                self.away = action == 'h';
            }
            return;
        }
        if ignore || self.away || !intermediates.is_empty() {
            return;
        }
        let first = usize::from(values.next().unwrap_or(0));
        let count = first.max(1);
        let top = self.top();
        match action {
            'A' => self.row = self.row.saturating_sub(count).max(top),
            'B' | 'e' => self.go_to(self.row + count),
            'C' | 'a' => self.set_col(self.col.saturating_add(count)),
            'D' => self.col = self.col.saturating_sub(count),
            'E' => {
                self.go_to(self.row.saturating_add(count));
                self.col = 0;
            }
            'F' => {
                self.row = self.row.saturating_sub(count).max(top);
                self.col = 0;
            }
            'G' | '`' => self.set_col(count - 1),
            'd' => self.go_to(top.saturating_add(count - 1)),
            'H' | 'f' => {
                self.go_to(top.saturating_add(count - 1));
                self.set_col(usize::from(values.next().unwrap_or(1).max(1)) - 1);
            }
            'J' => self.clear(first),
            'K' => self.erase(first),
            'X' => {
                let col = self.col;
                let line = self.line();
                line.iter_mut().skip(col).take(count).for_each(|cell| *cell = ' ');
            }
            'P' => {
                let col = self.col;
                let line = self.line();
                if col < line.len() {
                    line.drain(col..(col + count).min(line.len()));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &str) -> String {
        printed(bytes.as_bytes(), 24).text
    }

    #[test]
    fn what_was_printed_reads_as_lines_without_colors() {
        assert_eq!(text("\x1b[1;31merror\x1b[0m: no such file\r\nexit\r\n"), "error: no such file\nexit");
        assert_eq!(text("\r\n\r\n  indented  \r\n\r\n"), "  indented");
        assert_eq!(text(""), "");
    }

    #[test]
    fn a_line_written_over_keeps_what_was_written_last() {
        assert_eq!(text("10%\r50%\r100%\x1b[K\r\ndone"), "100%\ndone");
        assert_eq!(text("Downloading... 3/10\r\x1b[2KDownloaded\r\n"), "Downloaded");
        assert_eq!(text("abc\x08\x08X\r\n"), "aXc");
    }

    #[test]
    fn a_screen_drawn_by_position_reads_in_order() {
        let drawn = "\x1b[?25l\x1b[2J\x1b[m\x1b[Hfirst\x1b[K\x1b[2;1Hsecond\x1b[K\x1b[?25h\x1b[3;1Hthird";
        assert_eq!(text(drawn), "first\nsecond\nthird");
        let tall: String = (1..=30).map(|n| format!("line {n}\r\n")).collect();
        assert_eq!(text(&format!("{tall}\x1b[24;1Hlast")), {
            let mut lines: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
            lines.push("last".into());
            lines.join("\n")
        });
    }

    #[test]
    fn a_full_screen_program_leaves_nothing_behind() {
        assert_eq!(text("before\r\n\x1b[?1049h\x1b[Hmenu\x1b[?1049lafter\r\n"), "before\nafter");
    }

    #[test]
    fn what_is_printed_last_is_kept_however_much_came_before() {
        let many: String = (1..=10_000).map(|n| format!("{n}\r\n")).collect();
        let kept = text(&many);
        assert!(kept.ends_with("9998\n9999\n10000"), "{}", &kept[kept.len() - 40..]);
        assert!(text(&format!("{many}\x1b[2Agone\x1b[K")).ends_with("9998\ngone\n10000"));
        assert!(text(&format!("{many}\x1b[9999E\x1b[9999Bend")).ends_with("10000\nend"), "a screen ends somewhere");
    }

    #[test]
    fn what_was_cleared_is_gone() {
        assert_eq!(text("first line\r\n\x1b[H\x1b[2Jok\r\n"), "ok");
        assert_eq!(text("one\r\ntwo\r\nthree\x1b[2;2H\x1b[J"), "one\nt");
        assert_eq!(text("one\r\ntwo\r\nthree\x1b[2;2H\x1b[1J"), "  o\nthree");
        let tall: String = (1..=30).map(|n| format!("line {n}\r\n")).collect();
        let cleared = text(&format!("{tall}\x1b[H\x1b[2Jok"));
        assert!(cleared.starts_with("line 1\n") && cleared.ends_with("line 7\nok"), "{cleared}");
        assert_eq!(text(&format!("{tall}\x1b[H\x1b[2J\x1b[3Jok")), "ok");
        assert_eq!(text("one\r\ntwo\x1b[9J\x1b[9K"), "one\ntwo", "there is no such way to clear");
        assert_eq!(text(&format!("{tall}\x1b[4J")), text(&tall));
    }

    #[test]
    fn only_the_last_lines_are_kept() {
        let many: String = (1..=200).map(|n| format!("{n}\r\n")).collect();
        let kept = printed(many.as_bytes(), 24);
        assert!(kept.cut);
        assert_eq!(kept.text.lines().count(), MOST_LINES);
        assert!(kept.text.ends_with("\n200") && kept.text.starts_with("121\n"), "{}", kept.text);
        let wide = format!("{}\r\nend", "x".repeat(MOST_CHARS + 10));
        assert_eq!(printed(wide.as_bytes(), 24), Printed { text: "end".into(), cut: true });
    }
}
