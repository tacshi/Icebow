use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::SessionId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub String);

/// Metadata for an Alton-managed dev server running inside a [`Shell`] terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevServer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl DevServer {
    /// Display name for chips, tray rows, and terminal tabs, falling back to `command` or `"Dev server"`.
    pub fn display_name<'a>(&'a self, command: Option<&'a str>) -> &'a str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| command.map(str::trim).filter(|cmd| !cmd.is_empty()))
            .unwrap_or("Dev server")
    }

    /// Loopback URL to open or preview, preferring the explicit `url` or deriving `http://localhost:<port>`.
    pub fn preview_url(&self) -> Option<String> {
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|url| !url.is_empty()) {
            return Some(url.to_owned());
        }
        self.port.filter(|&port| port >= 1024).map(|port| format!("http://localhost:{port}"))
    }
}

/// Program execution status reported in-band via OSC 7501 (`working`, `blocked`, `done`, `error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatus {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shell {
    pub id: TerminalId,
    pub title: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u32>,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_server: Option<DevServer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_status: Option<ProgramStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub command: String,
    pub folder: String,
    pub code: u32,
    #[serde(default)]
    pub printed: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stopped: bool,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cells {
    pub cols: u16,
    pub rows: u16,
}

impl Cells {
    pub const LEAST: Cells = Cells { cols: 20, rows: 4 };

    pub fn usable(self) -> bool {
        self.cols >= Self::LEAST.cols && self.rows >= Self::LEAST.rows
    }
}

const HIDE_CURSOR: &[u8] = b"\x1b[?25l";
const SHOW_CURSOR: &[u8] = b"\x1b[?25h";

/// Compacts Windows ConPTY full-viewport repaint frames (`CSI ? 25 l ... CSI H ... CSI ? 25 h`)
/// whose trailing blank rows are drawn with repeated `CSI K \r\n` (or bare `\r\n` after `CSI 2 J`)
/// into `CSI J` (Erase to End of Display).
///
/// ConPTY repaints its entire viewport on every `ResizePseudoConsole` using `(rows - 1)` literal
/// `\r\n` linefeeds. Whenever a client's emulator currently has fewer rows than ConPTY had when
/// emitting that repaint (fullscreen restore, keyboard show/hide, multi-device viewing, or `Tail`
/// replay), the excess `\r\n`s scroll duplicate prompts and dozens of empty lines permanently into
/// scrollback. Requiring `rows_painted >= min_rows` guarantees the repaint already reached the
/// bottom of the viewport, so replacing the trailing blank rows with `CSI J` is screen-identical
/// and never erases a partial-screen TUI's bottom status bar.
pub fn compact_viewport_repaints(bytes: &[u8], min_rows: u16) -> Cow<'_, [u8]> {
    if min_rows < 2 || find_bytes(bytes, HIDE_CURSOR).is_none() {
        return Cow::Borrowed(bytes);
    }
    let mut out: Option<Vec<u8>> = None;
    let mut copied = 0usize;
    let mut scan = 0usize;
    while let Some(rel_hide) = find_bytes(&bytes[scan..], HIDE_CURSOR) {
        let hide_start = scan + rel_hide;
        let inner_start = hide_start + HIDE_CURSOR.len();
        let Some(rel_show) = find_bytes(&bytes[inner_start..], SHOW_CURSOR) else {
            break;
        };
        let inner_end = inner_start + rel_show;
        let inner = &bytes[inner_start..inner_end];
        if let Some(nested) = find_bytes(inner, HIDE_CURSOR) {
            scan = inner_start + nested;
            continue;
        }
        if let Some((cut_start, cut_end, replacement)) = compact_repaint_inner(inner, min_rows) {
            let buf = out.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
            buf.extend_from_slice(&bytes[copied..inner_start + cut_start]);
            buf.extend_from_slice(replacement);
            copied = inner_start + cut_end;
        }
        scan = inner_end + SHOW_CURSOR.len();
    }
    match out {
        Some(mut buf) => {
            buf.extend_from_slice(&bytes[copied..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(bytes),
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn compact_repaint_inner(inner: &[u8], min_rows: u16) -> Option<(usize, usize, &'static [u8])> {
    let (body_start, had_clear_all) = parse_repaint_prelude(inner)?;
    let body_end = strip_repaint_footer(inner, body_start)?;
    let body = &inner[body_start..body_end];
    let rows_painted = count_linear_rows(body)?;
    if rows_painted < usize::from(min_rows) {
        return None;
    }
    let (rel_start, replacement) = find_trailing_blank_cut(body, had_clear_all)?;
    Some((body_start + rel_start, body_end, replacement))
}

/// Parses ConPTY's prelude before the first painted row: optional `CSI 8;r;c t`, `CSI 2 J`, and
/// `CSI [0] m` resets, followed by cursor-home (`CSI [1][;1] H`).
fn parse_repaint_prelude(inner: &[u8]) -> Option<(usize, bool)> {
    let mut pos = 0usize;
    let mut had_clear_all = false;
    while pos < inner.len() {
        let rest = &inner[pos..];
        if let Some(next) = match_xtwinops_size(rest) {
            pos += next;
        } else if rest.starts_with(b"\x1b[2J") {
            had_clear_all = true;
            pos += 4;
        } else if rest.starts_with(b"\x1b[m") {
            pos += 3;
        } else if rest.starts_with(b"\x1b[0m") {
            pos += 4;
        } else {
            break;
        }
    }
    let home = match_cursor_home(&inner[pos..])?;
    Some((pos + home, had_clear_all))
}

fn match_xtwinops_size(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"\x1b[8;") {
        return None;
    }
    let mut i = 4;
    let rows_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == rows_start || bytes.get(i) != Some(&b';') {
        return None;
    }
    i += 1;
    let cols_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    (i > cols_start && bytes.get(i) == Some(&b't')).then_some(i + 1)
}

fn match_cursor_home(bytes: &[u8]) -> Option<usize> {
    for prefix in [b"\x1b[H".as_slice(), b"\x1b[1;1H", b"\x1b[1;H", b"\x1b[;1H", b"\x1b[;H"] {
        if bytes.starts_with(prefix) {
            return Some(prefix.len());
        }
    }
    None
}

/// Strips optional trailing OSC title sequences and the final cursor-restore `CSI [row][;col] H`.
fn strip_repaint_footer(inner: &[u8], body_start: usize) -> Option<usize> {
    let mut end = inner.len();
    while let Some(osc_start) = strip_trailing_osc(&inner[body_start..end]) {
        end = body_start + osc_start;
    }
    let cup_start = strip_trailing_cup(&inner[body_start..end])?;
    Some(body_start + cup_start)
}

fn strip_trailing_osc(slice: &[u8]) -> Option<usize> {
    let payload_end = if slice.ends_with(b"\x07") {
        slice.len() - 1
    } else if slice.ends_with(b"\x1b\\") {
        slice.len() - 2
    } else {
        return None;
    };
    let mut i = payload_end;
    while i > 0 {
        i -= 1;
        if slice[i] == 0x07 {
            return None;
        }
        if slice[i] == 0x1b {
            return (slice.get(i + 1) == Some(&b']')).then_some(i);
        }
    }
    None
}

fn strip_trailing_cup(slice: &[u8]) -> Option<usize> {
    if !slice.ends_with(b"H") {
        return None;
    }
    let mut i = slice.len() - 1;
    while i > 0 && (slice[i - 1].is_ascii_digit() || slice[i - 1] == b';') {
        i -= 1;
    }
    (i >= 2 && &slice[i - 2..i] == b"\x1b[").then_some(i - 2)
}

/// Counts how many rows `body` linearly paints using `\r\n` without any vertical cursor movement,
/// scroll-region change, or alternate-screen switch.
fn count_linear_rows(body: &[u8]) -> Option<usize> {
    let mut rows = 1usize;
    let mut i = 0usize;
    while i < body.len() {
        match body[i] {
            b'\n' => return None,
            b'\r' => {
                if body.get(i + 1) == Some(&b'\n') {
                    rows += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            0x1b => match body.get(i + 1) {
                Some(b'[') => {
                    let mut j = i + 2;
                    while j < body.len() && (0x20..=0x3F).contains(&body[j]) {
                        j += 1;
                    }
                    let final_byte = *body.get(j)?;
                    if !matches!(final_byte, b'm' | b'K' | b'C' | b'D' | b'G' | b'X' | b'P' | b'@') {
                        return None;
                    }
                    i = j + 1;
                }
                Some(b']') => {
                    let mut j = i + 2;
                    while j < body.len() {
                        if body[j] == 0x07 {
                            j += 1;
                            break;
                        }
                        if body[j] == 0x1b && body.get(j + 1) == Some(&b'\\') {
                            j += 2;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                }
                _ => return None,
            },
            _ => i += 1,
        }
    }
    Some(rows)
}

fn strip_trailing_el0(slice: &[u8]) -> Option<usize> {
    if slice.ends_with(b"\x1b[K") {
        Some(slice.len() - 3)
    } else if slice.ends_with(b"\x1b[0K") {
        Some(slice.len() - 4)
    } else {
        None
    }
}

/// Finds the trailing blank-row tail inside `body` and returns `(cut_start, replacement)`.
fn find_trailing_blank_cut(body: &[u8], had_clear_all: bool) -> Option<(usize, &'static [u8])> {
    if let Some(mut cur) = strip_trailing_el0(body) {
        let mut blank_crlfs = 0usize;
        let mut last_el_start = cur;
        while body[..cur].ends_with(b"\r\n") {
            let before_crlf = cur - 2;
            blank_crlfs += 1;
            cur = before_crlf;
            if let Some(el_start) = strip_trailing_el0(&body[..cur]) {
                cur = el_start;
                last_el_start = el_start;
            } else {
                break;
            }
        }
        if blank_crlfs == 0 {
            return None;
        }
        if cur == 0 || last_el_start == cur {
            return Some((cur, b"\x1b[J"));
        }
        if blank_crlfs >= 2 {
            return Some((cur + 2, b"\x1b[J"));
        }
        return None;
    }
    if had_clear_all && body.ends_with(b"\r\n\r\n") {
        let mut cur = body.len();
        let mut blank_crlfs = 0usize;
        while body[..cur].ends_with(b"\r\n") {
            cur -= 2;
            blank_crlfs += 1;
        }
        if blank_crlfs >= 2 {
            return Some((cur, b""));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Bytes, Call, Frame};

    #[test]
    fn a_shell_reads_as_the_protocol_document_shows_it() {
        let shell = Shell {
            id: TerminalId("t3".into()),
            title: "zsh".into(),
            folder: "/Users/ada/storefront".into(),
            session: Some(SessionId("w1".into())),
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
            program_status: None,
        };
        let json = json!({
            "id": "t3", "title": "zsh", "folder": "/Users/ada/storefront", "session": "w1", "cols": 80, "rows": 24
        });
        assert_eq!(serde_json::to_value(&shell).unwrap(), json);
        assert_eq!(serde_json::from_value::<Shell>(json).unwrap(), shell);
    }

    #[test]
    fn output_is_bytes_and_says_when_it_starts_the_screen_again() {
        let frame = Frame::Output { terminal: TerminalId("t3".into()), data: Bytes(b"ls\r\n".to_vec()), fresh: true };
        let json = json!({ "frame": "output", "terminal": "t3", "data": "bHMNCg==", "fresh": true });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
        let more = json!({ "frame": "output", "terminal": "t3", "data": "bHMNCg==" });
        let Frame::Output { fresh, .. } = serde_json::from_value::<Frame>(more).unwrap() else { panic!("output") };
        assert!(!fresh);
    }

    #[test]
    fn what_a_program_copied_is_text() {
        let frame = Frame::Copied { terminal: TerminalId("t3".into()), text: "cargo test".into() };
        let json = json!({ "frame": "copied", "terminal": "t3", "text": "cargo test" });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn a_new_shell_is_asked_for_with_its_size_and_where_it_starts() {
        let call = Call::OpenTerminal {
            session: Some(SessionId("w1".into())),
            projects: Vec::new(),
            size: Cells { cols: 100, rows: 30 },
            tag: Some("p4".into()),
        };
        let frame = Frame::Req { id: 3, call };
        let params = json!({ "session": "w1", "size": { "cols": 100, "rows": 30 }, "tag": "p4" });
        let json = json!({ "frame": "req", "id": 3, "method": "terminals.open", "params": params });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn a_command_is_run_in_a_session_and_its_terminal_names_it() {
        let size = Cells { cols: 100, rows: 30 };
        let call = Call::Run { session: SessionId("w1".into()), command: "make test".into(), size, tag: None };
        let frame = Frame::Req { id: 4, call };
        let params = json!({ "session": "w1", "command": "make test", "size": { "cols": 100, "rows": 30 } });
        let json = json!({ "frame": "req", "id": 4, "method": "terminals.run", "params": params });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
        let shell = json!({ "id": "t4", "title": "zsh", "folder": "/tmp", "command": "make test", "ended": 2 });
        let shell: Shell = serde_json::from_value(shell).unwrap();
        assert_eq!((shell.command.as_deref(), shell.ended), (Some("make test"), Some(2)));
    }

    #[test]
    fn a_size_too_small_to_type_in_is_not_given_to_a_shell() {
        assert!(Cells { cols: 80, rows: 24 }.usable());
        assert!(!Cells { cols: 1, rows: 1 }.usable());
        assert!(!Cells { cols: 80, rows: 2 }.usable());
    }

    #[test]
    fn a_dev_server_shell_round_trips_and_derives_preview_url() {
        let server = DevServer { name: Some("web".into()), port: Some(5173), url: None };
        assert_eq!(server.display_name(Some("npm run dev")), "web");
        assert_eq!(server.preview_url().as_deref(), Some("http://localhost:5173"));
        let shell = Shell {
            id: TerminalId("t5".into()),
            title: "web".into(),
            folder: "/Users/ada/storefront".into(),
            session: Some(SessionId("w1".into())),
            ended: None,
            cols: 120,
            rows: 36,
            agent: false,
            command: Some("npm run dev".into()),
            dev_server: Some(server),
            program_status: None,
        };
        let encoded = serde_json::to_value(&shell).unwrap();
        assert_eq!(encoded["dev_server"], json!({ "name": "web", "port": 5173 }));
        assert_eq!(serde_json::from_value::<Shell>(encoded).unwrap(), shell);

        let with_status = Shell {
            program_status: Some(ProgramStatus {
                state: "blocked".into(),
                kind: Some("permission".into()),
                detail: Some("Run tests?".into()),
            }),
            ..shell
        };
        let encoded = serde_json::to_value(&with_status).unwrap();
        assert_eq!(
            encoded["program_status"],
            json!({ "state": "blocked", "kind": "permission", "detail": "Run tests?" })
        );
        assert_eq!(serde_json::from_value::<Shell>(encoded).unwrap(), with_status);
    }

    #[test]
    fn compacts_conpty_full_viewport_blank_row_repaints_into_erase_to_end() {
        let mut full = b"\x1b[?25l\x1b[8;52;168t\x1b[HPS C:\\Users\\Rocky>\x1b[K\r\n".to_vec();
        for _ in 0..50 {
            full.extend_from_slice(b"\x1b[K\r\n");
        }
        full.extend_from_slice(b"\x1b[K\x1b[1;20H\x1b[?25h");
        assert_eq!(
            compact_viewport_repaints(&full, 49).as_ref(),
            b"\x1b[?25l\x1b[8;52;168t\x1b[HPS C:\\Users\\Rocky>\x1b[J\x1b[1;20H\x1b[?25h"
        );

        // Full-width line without EL(0) before its CRLF keeps that single CRLF so its last cell stays intact.
        let mut full_width = b"\x1b[?25l\x1b[H0123456789\r\n".to_vec();
        for _ in 0..22 {
            full_width.extend_from_slice(b"\x1b[K\r\n");
        }
        full_width.extend_from_slice(b"\x1b[K\x1b[2;1H\x1b[?25h");
        assert_eq!(
            compact_viewport_repaints(&full_width, 24).as_ref(),
            b"\x1b[?25l\x1b[H0123456789\r\n\x1b[J\x1b[2;1H\x1b[?25h"
        );

        // Empty-screen CSI 2 J + bare CRLFs + OSC title collapses all bare CRLFs.
        let mut empty = b"\x1b[?25l\x1b[2J\x1b[m\x1b[H".to_vec();
        for _ in 0..41 {
            empty.extend_from_slice(b"\r\n");
        }
        empty.extend_from_slice(b"\x1b[H\x1b]0;pwsh.exe\x07\x1b[?25h");
        assert_eq!(
            compact_viewport_repaints(&empty, 38).as_ref(),
            b"\x1b[?25l\x1b[2J\x1b[m\x1b[H\x1b[H\x1b]0;pwsh.exe\x07\x1b[?25h"
        );
    }

    #[test]
    fn leaves_partial_tui_repaints_and_bottom_status_bars_untouched() {
        // Partial repaint (only 4 rows on a 24-row terminal) must stay untouched so lower rows survive.
        let partial = b"\x1b[?25l\x1b[Htop\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\x1b[1;4H\x1b[?25h";
        assert_eq!(compact_viewport_repaints(partial, 24).as_ref(), partial);

        // Full-height repaint whose bottom row carries a status bar has no trailing blank rows.
        let mut with_status = b"\x1b[?25l\x1b[Hbody\x1b[K\r\n".to_vec();
        for _ in 0..22 {
            with_status.extend_from_slice(b"\x1b[K\r\n");
        }
        with_status.extend_from_slice(b"STATUS\x1b[K\x1b[1;5H\x1b[?25h");
        assert_eq!(compact_viewport_repaints(&with_status, 24).as_ref(), with_status.as_slice());

        // Concatenated Tail replay compacts every qualifying frame while preserving surrounding output.
        let mut combined = b"init\r\n".to_vec();
        combined.extend_from_slice(b"\x1b[?25l\x1b[HPS> \x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\x1b[1;5H\x1b[?25h");
        combined.extend_from_slice(b"tail");
        assert_eq!(
            compact_viewport_repaints(&combined, 4).as_ref(),
            b"init\r\n\x1b[?25l\x1b[HPS> \x1b[J\x1b[1;5H\x1b[?25htail"
        );
    }
}
