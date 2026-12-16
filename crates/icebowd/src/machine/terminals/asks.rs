use std::num::NonZeroU16;

use icebow_proto::{Bytes, Cells, MAX_FRAME, ProgramStatus};
use vt100::{Callbacks, Parser, Screen};

/// The host's own copy of a terminal's screen, kept to hear what its program asks of its terminal:
/// what kind of terminal it is, where the cursor is, which of its modes are on, how big it is,
/// which capabilities it has, and to copy text. The host answers and copies, as tmux and mosh do,
/// and not the devices that show the terminal: so each question gets one answer, at once, however
/// many devices show it and while none does, and nothing is answered or copied again when a device
/// that comes later is shown what was printed before.
pub(crate) struct Asks {
    copy: Parser<Listening>,
    capabilities: Capabilities,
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
}

impl Asks {
    pub(crate) fn new(size: Cells) -> Self {
        let (rows, cols) = dimensions(size).unwrap_or((Parser::DEFAULT_ROWS, Parser::DEFAULT_COLS));
        Self {
            copy: Parser::new_with_callbacks(rows, cols, 0, Listening::default()),
            capabilities: Capabilities::default(),
        }
    }

    /// Takes what the program printed: what it asked there. A capability it asks for is answered in
    /// its place among the other answers, as a program waits for them in the order it asked.
    pub(crate) fn heard(&mut self, printed: &[u8]) -> Asked {
        let mut rest = printed;
        let mut program_status = None;
        while !rest.is_empty() {
            let (read, answer, status) = self.capabilities.read(rest);
            self.copy.process(&rest[..read]);
            if let Some(answer) = answer {
                self.copy.callbacks_mut().answered(&answer);
            }
            if status.is_some() {
                program_status = status;
            }
            rest = &rest[read..];
        }
        let mut asked = self.copy.callbacks_mut().heard();
        asked.program_status = program_status;
        asked
    }

    pub(crate) fn resize(&mut self, size: Cells) {
        if let Some((rows, cols)) = dimensions(size) {
            self.copy.set_size(rows, cols);
        }
    }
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
        assert_eq!(heard((80, 24), asks), Asked { answers: PRIMARY.into(), copied: None, program_status: None });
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
