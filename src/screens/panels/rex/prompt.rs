//! High-precision classifier for OSC 7501 `blocked` Rex terminal panes.
//!
//! OSC 7501 reports *status* (`blocked`, `permission | question | auth`, optional 1-line detail),
//! not an interactive choice schema. This module inspects `(program_kind, bottom_screen_lines)`
//! so Icebow never blindly injects `y\r` / `n\r` into free-text prompts, password fields, or
//! non-binary TUI selectors.

use icebow_proto::PasswordAsk;

use super::title_case_token;
use crate::i18n::{tr_args_string, tr_string};

/// Exact PTY input action triggered by a verified confirmation button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PromptAction {
    /// Writes exact literal bytes to the PTY (e.g. `"y\r"`, `"n\r"`, `"yes\r"`, `"no\r"`).
    Raw(String),
    /// Moves a highlighted bottom-anchored TUI selector by `delta` rows (negative = Up,
    /// positive = Down, `0` = already selected) and presses Enter (`\r`).
    TuiSelect { delta: isize },
}

/// One verified quick-action choice extracted from an active bottom-anchored prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PromptOption {
    /// Short key badge or identifier shown to the user (e.g. `"1"`, `"y"`, `"yes"`).
    pub key_label: String,
    /// Concise button label shown in the banner (e.g. `"Allow once"`, `"Yes"`).
    pub label: String,
    /// Full accessible name describing the option and keystroke.
    pub spoken: String,
    /// Whether this choice is the safe/highlighted primary default.
    pub is_primary: bool,
    /// Exact PTY action to perform when pressed.
    pub action: PromptAction,
}

impl PromptOption {
    /// The words on its button: a row of a menu goes by its number too, as it does on the screen.
    pub(super) fn title(&self) -> String {
        match self.action {
            PromptAction::TuiSelect { .. } => format!("{} \u{00b7} {}", self.key_label, self.label),
            PromptAction::Raw(_) => self.label.clone(),
        }
    }
}

/// Where a dialog of the computer's system that wants the password is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DialogAnswer {
    /// From this device, with the password.
    Here(PasswordAsk),
    /// Only on the computer's screen, which this device can view: the computer is locked, or its
    /// host is too old to say what the dialog wants.
    OnItsScreen,
}

/// Interaction mode rendered in the Rex blocked-pane attention banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BlockedMode {
    /// OSC 7501 `kind=auth`: direct PTY focus only (never plaintext input or `Yes`/`No`).
    Auth,
    /// The computer's system asks for the password in a dialog of its own, and the pane waits for
    /// that: nothing typed in the terminal is heard, Control C among it.
    Dialog(DialogAnswer),
    /// Strictly verified bottom-anchored confirmation (`[y/N]`, `(yes/no)`, or active TUI menu).
    VerifiedChoices { asks: Option<String>, options: Vec<PromptOption> },
    /// The program names the single keys it waits for (`Enter continue, Space skip:`), and reads
    /// no words.
    PressKey { asks: Option<String>, options: Vec<PromptOption> },
    /// Safe default: native Reply composer (`Call::RexSend`) + `Esc` / `Ctrl+C`.
    OpenReply,
}

impl BlockedMode {
    /// What the program asks, in its own words, where its last line says so beside the answers.
    fn asks(&self) -> Option<&str> {
        match self {
            Self::VerifiedChoices { asks, .. } | Self::PressKey { asks, .. } => asks.as_deref(),
            Self::Auth | Self::Dialog(_) | Self::OpenReply => None,
        }
    }
}

/// Stable identity of one OSC 7501 `blocked` prompt on a specific Rex pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockedPromptIdentity {
    pub pane_key: (String, String, String),
    pub kind: Option<String>,
    pub detail: Option<String>,
}

/// Stabilized attention banner state for a blocked Rex pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockedBannerState {
    pub sig: String,
    pub caption: String,
    /// What the caption leaves to say, in quieter words.
    pub about: Option<String>,
    pub mode: BlockedMode,
}

impl BlockedBannerState {
    /// This state of a pane that waits for a password, once `computer`, which it runs on, shows a
    /// dialog for it: `ask`, when that can be answered from here.
    pub(super) fn with_dialog(self, computer: &str, ask: Option<PasswordAsk>) -> Self {
        let asks = || tr_args_string("app.rex_prompt.name_asks_for_its_password", &[("name", &computer)]);
        let (sig, caption, about, answer) = match ask {
            Some(ask) => (
                format!("{}|dialog {}", self.sig, ask.window),
                if ask.says.is_empty() { asks() } else { ask.says.clone() },
                tr_args_string("app.rex_prompt.name_wants_touch_id_or_password", &[("name", &computer)]),
                DialogAnswer::Here(ask),
            ),
            None => (self.sig, asks(), tr_string("app.rex_prompt.answer_it_on_its_screen"), DialogAnswer::OnItsScreen),
        };
        Self { sig, caption, about: Some(about), mode: BlockedMode::Dialog(answer) }
    }
}

/// Retains the controls read from the screen across transient `SIGWINCH` screen clears and partial
/// TUI repaints for the same OSC 7501 `(pane_key, kind, detail)` prompt, preventing resize ↔ redraw
/// height oscillation between them and [`BlockedMode::OpenReply`].
#[derive(Debug, Default)]
pub(super) struct BlockedPromptStabilizer {
    last: Option<(BlockedPromptIdentity, BlockedBannerState)>,
}

impl BlockedPromptStabilizer {
    pub(super) fn reset(&mut self) {
        self.last = None;
    }

    pub(super) fn resolve(
        &mut self,
        pane_key: &(String, String, String),
        program_kind: Option<&str>,
        program_detail: Option<&str>,
        live_text: Option<&str>,
        snap_output: Option<&str>,
    ) -> Option<BlockedBannerState> {
        let identity = BlockedPromptIdentity {
            pane_key: pane_key.clone(),
            kind: program_kind.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()),
            detail: program_detail.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        };
        if self.last.as_ref().is_some_and(|(prev_id, _)| prev_id != &identity) {
            self.last = None;
        }

        let screen = select_blocked_screen(live_text, snap_output);
        if icebow_proto::notice::is_rex_transient_auth_progress(program_kind, program_detail, screen) {
            self.last = None;
            return None;
        }

        let mode = classify_blocked_prompt(program_kind, program_detail, screen);
        let still_drawing = |shown: &BlockedMode| match shown {
            BlockedMode::VerifiedChoices { .. } => !is_open_freetext_screen(screen),
            // A program that names its keys prints them once, so other words are the next prompt.
            BlockedMode::PressKey { .. } => !has_meaningful_screen_content(screen),
            _ => false,
        };
        if let Some((_, prev)) = &self.last
            && matches!(mode, BlockedMode::OpenReply)
            && still_drawing(&prev.mode)
        {
            return Some(prev.clone());
        }

        let caption = attention_caption(program_kind, identity.detail.as_deref().or(mode.asks()), &mode);
        let about = matches!(mode, BlockedMode::Auth).then(|| tr_string("app.rex_prompt.type_it_in_the_terminal"));
        let sig = blocked_signature(program_kind, program_detail, screen);
        let next = BlockedBannerState { sig, caption, about, mode };
        self.last = Some((identity, next.clone()));
        Some(next)
    }
}

/// True when `screen_text` contains at least one meaningful line after stripping trailing
/// separator rules and TUI footer hints (such as `esc to cancel`).
pub(super) fn has_meaningful_screen_content(screen_text: Option<&str>) -> bool {
    let Some(raw) = screen_text else {
        return false;
    };
    let tail = active_tail_lines(raw, 20);
    !trim_trailing_chrome(&tail).is_empty()
}

/// Picks the best screen text between the live emulator buffer and the latest server snapshot,
/// avoiding transient mid-redraw empty/chrome-only frames when the other source has real content.
pub(super) fn select_blocked_screen<'a>(live_text: Option<&'a str>, snap_output: Option<&'a str>) -> Option<&'a str> {
    let live = live_text.filter(|s| !s.trim().is_empty());
    let snap = snap_output.filter(|s| !s.trim().is_empty());
    if has_meaningful_screen_content(live) {
        live
    } else if has_meaningful_screen_content(snap) {
        snap
    } else {
        live.or(snap)
    }
}

/// True when the active bottom meaningful line is an explicit open free-text prompt (`>`, `❯`, `$`).
pub(super) fn is_open_freetext_screen(screen_text: Option<&str>) -> bool {
    let Some(raw) = screen_text else {
        return false;
    };
    let tail = active_tail_lines(raw, 20);
    let meaningful = trim_trailing_chrome(&tail);
    meaningful.last().is_some_and(|line| is_open_freetext_prompt(line))
}

/// Classifies how Icebow should present controls for a `blocked` Rex pane.
///
/// Safety invariants:
/// - `kind=auth` always resolves to [`BlockedMode::Auth`].
/// - `kind=question` resolves to [`BlockedMode::OpenReply`], unless the program names the keys it
///   waits for: then words cannot answer it.
/// - An active free-text prompt at the bottom of the screen (e.g. `> `, `❯ `, `$ `, `% `)
///   always gates off screen-parsed confirmation buttons and resolves to [`BlockedMode::OpenReply`],
///   preventing prose numbered lists above a chat box from being mistaken for a TUI menu.
pub(super) fn classify_blocked_prompt(
    program_kind: Option<&str>,
    program_detail: Option<&str>,
    screen_text: Option<&str>,
) -> BlockedMode {
    let kind = program_kind.map(|k| k.trim().to_ascii_lowercase());
    if kind.as_deref() == Some("auth") {
        return BlockedMode::Auth;
    }

    let Some(raw) = screen_text else {
        return BlockedMode::OpenReply;
    };
    let tail = active_tail_lines(raw, 20);
    if tail.is_empty() {
        return BlockedMode::OpenReply;
    }

    // Strip trailing pure-rule lines and TUI shortcut hints (e.g. `? for shortcuts`, `esc to cancel`).
    let meaningful = trim_trailing_chrome(&tail);
    if meaningful.is_empty() {
        return BlockedMode::OpenReply;
    }

    let bottom = meaningful[meaningful.len() - 1].as_str();

    // Gate 1: If the active bottom line is an open free-text chat or shell input prompt,
    // never synthesize binary or menu buttons.
    if is_open_freetext_prompt(bottom) {
        return BlockedMode::OpenReply;
    }

    // The program itself says which keys it waits for (`Enter continue, Space skip:`).
    if let Some((asks, options)) = parse_named_keys(bottom) {
        return BlockedMode::PressKey { asks: question(&asks), options };
    }
    if kind.as_deref() == Some("question") {
        return BlockedMode::OpenReply;
    }

    // Gate 2: Bottom-anchored TUI numbered selector with an active highlight cursor
    // (e.g. `❯ 1. Yes, allow once` / `  2. Yes, allow for this session` / `  3. No`).
    if let Some(options) = parse_bottom_tui_selector(&meaningful) {
        return BlockedMode::VerifiedChoices { asks: None, options };
    }

    // Gate 3: Literal `yes`/`no` confirmation (OpenSSH host key, Terraform `Only 'yes' will be accepted`).
    if let Some(options) = parse_literal_yes_no(&meaningful, program_detail) {
        return BlockedMode::VerifiedChoices { asks: None, options };
    }

    // Gate 4: Classic single-key `[y/N]`, `[Y/n]`, `(y/n)` on the active final prompt line.
    if let Some((asks, options)) = parse_classic_yn(bottom) {
        return BlockedMode::VerifiedChoices { asks: question(asks), options };
    }

    BlockedMode::OpenReply
}

/// `words` as the question of a banner, when there are any.
fn question(words: &str) -> Option<String> {
    let words = words.trim();
    (!words.is_empty()).then(|| truncate_chars(words, 120))
}

/// Builds an honest, non-misleading caption for the blocked attention banner.
///
/// Unlike the old fallback (`"Permission · Waiting for reply"`), this avoids over-claiming a
/// binary permission dialog when `program_detail` is empty and no confirmation widget is on screen.
pub(super) fn attention_caption(
    program_kind: Option<&str>,
    program_detail: Option<&str>,
    mode: &BlockedMode,
) -> String {
    let kind = program_kind.map(str::trim).filter(|k| !k.is_empty());
    let detail = program_detail.map(str::trim).filter(|d| !d.is_empty());
    match (mode, kind, detail) {
        (BlockedMode::Auth, _, Some(d)) => tr_args_string("app.rex_prompt.authentication_d", &[("d", &d)]),
        (BlockedMode::Auth | BlockedMode::Dialog(_), _, None) => tr_string("app.rex_prompt.password_needed"),
        (BlockedMode::PressKey { .. } | BlockedMode::Dialog(_), _, Some(d)) => d.to_owned(),
        (BlockedMode::PressKey { .. }, _, None) => tr_string("app.rex_prompt.waiting_for_a_key"),
        (BlockedMode::VerifiedChoices { .. }, Some(k), Some(d)) => format!("{} \u{00b7} {d}", title_case_token(k)),
        (BlockedMode::VerifiedChoices { .. }, None, Some(d)) => d.to_owned(),
        (BlockedMode::VerifiedChoices { .. }, _, None) => tr_string("app.rex_prompt.confirm_action"),
        (BlockedMode::OpenReply, Some(k), Some(d)) if k.eq_ignore_ascii_case("permission") => {
            tr_args_string("app.rex_prompt.needs_reply_d", &[("d", &d)])
        }
        (BlockedMode::OpenReply, Some(k), Some(d)) => format!("{} \u{00b7} {d}", title_case_token(k)),
        (BlockedMode::OpenReply, None, Some(d)) => d.to_owned(),
        (BlockedMode::OpenReply, _, None) => tr_string("app.rex_prompt.waiting_for_reply"),
    }
}

/// Stable signature for the current `blocked` attention state so dismissing or replying can
/// optimistically quiet the banner until a new `blocked` prompt arrives.
pub(super) fn blocked_signature(
    program_kind: Option<&str>,
    program_detail: Option<&str>,
    screen_text: Option<&str>,
) -> String {
    let kind = program_kind.map(str::trim).unwrap_or("");
    let detail = program_detail.map(str::trim).unwrap_or("");
    let tail = screen_text
        .map(|s| {
            let raw_tail = active_tail_lines(s, 20);
            let meaningful = trim_trailing_chrome(&raw_tail);
            let source = if meaningful.is_empty() { &raw_tail } else { &meaningful };
            let start = source.len().saturating_sub(4);
            source[start..].join("\n")
        })
        .unwrap_or_default();
    format!("{kind}|{detail}|{tail}")
}

/// Encodes `PromptAction` into one or more sequential PTY writes, respecting DECCKM
/// `application_cursor` mode for arrow keys. Multi-row movements emit individual arrow steps so
/// TUI event loops never drop or coalesce concatenated escape sequences before `\r`.
pub(super) fn encode_prompt_action(action: &PromptAction, application_cursor: bool) -> Vec<String> {
    match action {
        PromptAction::Raw(bytes) => vec![bytes.clone()],
        PromptAction::TuiSelect { delta } => {
            let count = delta.unsigned_abs().min(8);
            let mut steps = Vec::with_capacity(count + 1);
            if count > 0 {
                let arrow = match (*delta < 0, application_cursor) {
                    (true, true) => "\x1bOA",
                    (true, false) => "\x1b[A",
                    (false, true) => "\x1bOB",
                    (false, false) => "\x1b[B",
                };
                for _ in 0..count {
                    steps.push(arrow.to_owned());
                }
            }
            steps.push("\r".to_owned());
            steps
        }
    }
}

fn active_tail_lines(raw: &str, max_lines: usize) -> Vec<String> {
    let cleaned = strip_ansi(raw);
    let mut non_empty: Vec<String> =
        cleaned.lines().map(|l| l.trim_end().to_owned()).filter(|l| !l.trim().is_empty()).collect();
    if non_empty.len() > max_lines {
        non_empty.drain(..non_empty.len() - max_lines);
    }
    non_empty
}

pub(super) fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(&c) = chars.peek() {
                        if (' '..='?').contains(&c) {
                            chars.next();
                        } else if ('@'..='~').contains(&c) {
                            chars.next();
                            break;
                        } else {
                            // Malformed or aborted CSI (e.g. newline); stop without swallowing text.
                            break;
                        }
                    }
                }
                // OSC (`]`), APC (`_`), DCS (`P`), PM (`^`), SOS (`X`) control strings terminated by BEL or ST.
                Some(']' | '_' | 'P' | '^' | 'X') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\u{009c}' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(c) if !c.is_control() => {
                    chars.next();
                }
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_separator_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '-' | '='
                        | '_'
                        | '─'
                        | '━'
                        | '═'
                        | '╌'
                        | '╍'
                        | '┄'
                        | '┅'
                        | '╭'
                        | '╮'
                        | '╰'
                        | '╯'
                        | '┌'
                        | '┐'
                        | '└'
                        | '┘'
                        | '├'
                        | '┤'
                        | '┬'
                        | '┴'
                        | '┼'
                        | '│'
                        | '┃'
                        | '║'
                )
        })
}

fn is_footer_hint_line(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    // Never mistake an actual confirmation prompt or numbered option for a hint line.
    if parse_tui_option_line(line).is_some() || parse_classic_yn(line).is_some() {
        return false;
    }
    let hint_markers = [
        "? for shortcuts",
        "esc to cancel",
        "escape to cancel",
        "enter to confirm",
        "enter to select",
        "↑/↓",
        "↑↓",
        "arrow keys",
        "shift+tab",
        "ctrl+c to cancel",
        "ctrl+o to",
        "tab to ",
        "for help",
    ];
    hint_markers.iter().any(|m| lower.contains(m))
}

fn trim_trailing_chrome(lines: &[String]) -> Vec<String> {
    let mut end = lines.len();
    // Skip trailing separator bars and short TUI shortcut hints (at most 4 lines so we never
    // swallow real prompt content).
    let mut skipped_hints = 0;
    while end > 0 {
        let cur = &lines[end - 1];
        if is_separator_line(cur) {
            end -= 1;
        } else if skipped_hints < 3 && is_footer_hint_line(cur) {
            end -= 1;
            skipped_hints += 1;
        } else {
            break;
        }
    }
    lines[..end].to_vec()
}

fn unwrap_box_and_cursor(line: &str) -> &str {
    let mut s = line.trim();
    // Strip optional vertical box-drawing borders on left/right (e.g. `│ > █ │`).
    if let Some(inner) = s.strip_prefix('│').or_else(|| s.strip_prefix('┃')).or_else(|| s.strip_prefix('║')) {
        s = inner.trim();
    }
    if let Some(inner) = s.strip_suffix('│').or_else(|| s.strip_suffix('┃')).or_else(|| s.strip_suffix('║')) {
        s = inner.trim();
    }
    // Strip trailing terminal cursor block glyphs.
    s.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '█' | '▌' | '▎' | '▏' | '▉' | '▊' | '▋' | '▍' | '▒' | '░' | '▯' | '▮')
    })
}

fn is_open_freetext_prompt(line: &str) -> bool {
    let s = unwrap_box_and_cursor(line);
    if s.is_empty() {
        return false;
    }
    // Never classify a numbered option or explicit y/n line as an open prompt.
    if parse_tui_option_line(s).is_some() || parse_classic_yn(s).is_some() {
        return false;
    }
    // Bare interactive agent/REPL/shell prompt markers: `>`, `❯`, `›`, `$`, `%`, `#`, `»`, `>>>`.
    if matches!(s, ">" | "›" | "❯" | "$" | "%" | "#" | "»" | ">>>" | "...") {
        return true;
    }
    // Shell prompt ending with a sigil after cwd/host (e.g. `~/Code/Icebow %`, `user@host $`, `~/app ❯`).
    if (s.ends_with(" $") || s.ends_with(" %") || s.ends_with(" ❯") || s.ends_with(" ›") || s.ends_with(" #"))
        && !s.contains('?')
    {
        return true;
    }
    // Chat prompt with placeholder text like `> Ask anything...` or `❯ Type a message...`.
    if let Some(rest) = s.strip_prefix("> ").or_else(|| s.strip_prefix("❯ ")).or_else(|| s.strip_prefix("› ")) {
        let rest_lower = rest.trim().to_ascii_lowercase();
        if rest_lower.is_empty()
            || rest_lower.starts_with("ask ")
            || rest_lower.starts_with("type ")
            || rest_lower.starts_with("reply ")
            || rest_lower.starts_with("enter a prompt")
            || rest_lower.starts_with("send a message")
            || rest_lower.starts_with("try \"")
        {
            return true;
        }
    }
    false
}

struct ParsedTuiOption {
    number: usize,
    selected: bool,
    label: String,
}

fn parse_tui_option_line(line: &str) -> Option<ParsedTuiOption> {
    let s = unwrap_box_and_cursor(line);
    let (selected, rest) = if let Some(after) = s
        .strip_prefix('❯')
        .or_else(|| s.strip_prefix('›'))
        .or_else(|| s.strip_prefix('▸'))
        .or_else(|| s.strip_prefix('▶'))
        .or_else(|| s.strip_prefix('●'))
        .or_else(|| s.strip_prefix('→'))
        .or_else(|| s.strip_prefix('>'))
        .or_else(|| s.strip_prefix('*'))
    {
        (true, after.trim_start())
    } else {
        (false, s)
    };

    let first = rest.chars().next()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let number = (first as u8 - b'0') as usize;
    if !(1..=5).contains(&number) {
        return None;
    }
    let after_digit = &rest[1..];
    let after_delim = after_digit
        .strip_prefix('.')
        .or_else(|| after_digit.strip_prefix(')'))
        .or_else(|| after_digit.strip_prefix(':'))?;
    // Require whitespace after delimiter so version numbers or paths don't match.
    if !after_delim.starts_with(char::is_whitespace) {
        return None;
    }
    let label = after_delim.trim();
    if label.is_empty() {
        return None;
    }
    Some(ParsedTuiOption { number, selected, label: label.to_owned() })
}

fn parse_bottom_tui_selector(lines: &[String]) -> Option<Vec<PromptOption>> {
    // Collect contiguous numbered option lines anchored at the very bottom of the meaningful lines.
    let mut parsed_rev: Vec<ParsedTuiOption> = Vec::new();
    for line in lines.iter().rev().take(6) {
        if is_separator_line(line) {
            if parsed_rev.is_empty() {
                continue;
            }
            break;
        }
        if let Some(opt) = parse_tui_option_line(line) {
            parsed_rev.push(opt);
        } else {
            break;
        }
    }
    if !(2..=5).contains(&parsed_rev.len()) {
        return None;
    }
    parsed_rev.reverse();

    // Must be strictly sequential 1..=N and have exactly one highlighted selection cursor
    // (guarantees an interactive TUI menu rather than static printed prose).
    for (idx, opt) in parsed_rev.iter().enumerate() {
        if opt.number != idx + 1 {
            return None;
        }
    }
    let selected_positions: Vec<usize> =
        parsed_rev.iter().enumerate().filter_map(|(i, o)| o.selected.then_some(i)).collect();
    if selected_positions.len() != 1 {
        return None;
    }
    let selected_idx = selected_positions[0];

    let options = parsed_rev
        .into_iter()
        .enumerate()
        .map(|(idx, opt)| {
            let short = truncate_chars(&opt.label, 28);
            let key_label = opt.number.to_string();
            let delta = idx as isize - selected_idx as isize;
            PromptOption {
                spoken: tr_args_string("app.rex_prompt.option_n_label", &[("n", &opt.number), ("label", &opt.label)]),
                label: short,
                key_label,
                is_primary: idx == selected_idx,
                action: PromptAction::TuiSelect { delta },
            }
        })
        .collect();
    Some(options)
}

fn parse_literal_yes_no(lines: &[String], detail: Option<&str>) -> Option<Vec<PromptOption>> {
    let bottom = unwrap_box_and_cursor(lines.last()?).to_ascii_lowercase();
    let window: String = lines.iter().rev().take(4).map(|s| s.to_ascii_lowercase()).collect::<Vec<_>>().join("\n");
    let detail_lower = detail.unwrap_or("").to_ascii_lowercase();

    let is_ssh_yes_no = bottom.contains("(yes/no") || bottom.contains("[yes/no");
    let is_terraform_yes = (window.contains("only 'yes' will be accepted")
        || detail_lower.contains("only 'yes' will be accepted"))
        && bottom.ends_with(':');

    if !is_ssh_yes_no && !is_terraform_yes {
        return None;
    }

    Some(vec![
        PromptOption {
            key_label: "yes".to_owned(),
            label: tr_string("app.rex_prompt.yes"),
            spoken: tr_string("app.rex_prompt.send_yes_and_press_enter"),
            is_primary: false,
            action: PromptAction::Raw("yes\r".to_owned()),
        },
        PromptOption {
            key_label: "no".to_owned(),
            label: tr_string("app.rex_prompt.no"),
            spoken: tr_string("app.rex_prompt.send_no_and_press_enter"),
            is_primary: false,
            action: PromptAction::Raw("no\r".to_owned()),
        },
    ])
}

/// The question before a `[y/N]` that ends the line, and its two answers.
fn parse_classic_yn(line: &str) -> Option<(&str, Vec<PromptOption>)> {
    let trimmed = unwrap_box_and_cursor(line).trim_end_matches(['?', ':', ' ']);
    let (yes_default, matched) = if trimmed.ends_with("[Y/n]") || trimmed.ends_with("(Y/n)") {
        (true, true)
    } else if trimmed.ends_with("[y/N]")
        || trimmed.ends_with("(y/N)")
        || trimmed.ends_with("[y/n]")
        || trimmed.ends_with("(y/n)")
        || trimmed.ends_with("[Y/N]")
        || trimmed.ends_with("(Y/N)")
    {
        (false, true)
    } else {
        (false, false)
    };
    if !matched {
        return None;
    }

    let options = vec![
        PromptOption {
            key_label: "y".to_owned(),
            label: tr_string("app.rex_prompt.yes"),
            spoken: tr_string("app.rex_prompt.send_y_and_press_enter"),
            is_primary: yes_default,
            action: PromptAction::Raw("y\r".to_owned()),
        },
        PromptOption {
            key_label: "n".to_owned(),
            label: tr_string("app.rex_prompt.no"),
            spoken: tr_string("app.rex_prompt.send_n_and_press_enter"),
            is_primary: false,
            action: PromptAction::Raw("n\r".to_owned()),
        },
    ];
    Some((&trimmed[..trimmed.rfind(['[', '('])?], options))
}

/// The question and the keys that answer it on a last line that names them, as
/// `System caches need sudo. Enter continue, Space skip:` or `Press Enter to continue or q to quit`.
/// Every part after the question must name a key and what it does, all in one way, so that no prose is
/// read as keys.
fn parse_named_keys(line: &str) -> Option<(String, Vec<PromptOption>)> {
    let line = unwrap_box_and_cursor(line)
        .trim_start_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '[' | '(' | '<'))
        .trim_end_matches([':', '.', '>', '\u{2026}', ' ']);
    let after_question = [". ", "? ", "! ", ": ", " - ", " \u{2014} ", " ("]
        .iter()
        .flat_map(|mark| line.match_indices(mark).map(|(at, mark)| (at + mark.trim_end().len(), at + mark.len())));
    let mut splits: Vec<(usize, usize)> = std::iter::once((0, 0)).chain(after_question).collect();
    splits.sort_unstable();
    splits.into_iter().find_map(|(question_ends, keys_start)| {
        let options = keys_named_in(line[keys_start..].trim_end_matches(')'))?;
        let question = line[..question_ends].trim_end_matches(['(', '-', '\u{2014}', ':', '.', ' ']);
        Some((if question.is_empty() { line } else { question }.to_owned(), options))
    })
}

fn keys_named_in(text: &str) -> Option<Vec<PromptOption>> {
    const CTRL_C: [&str; 4] = ["ctrl+c", "ctrl-c", "control-c", "^c"];
    // What a person enters, rather than what the Enter key does.
    const ENTERED: [&str; 14] = [
        "the",
        "a",
        "an",
        "your",
        "its",
        "password",
        "passphrase",
        "pin",
        "code",
        "name",
        "value",
        "number",
        "text",
        "path",
    ];
    let spaced = text.replace(" or ", ", ").replace(" and ", ", ");
    let parts: Vec<&str> = spaced.split([',', '|', ';', '\u{00b7}']).map(str::trim).filter(|p| !p.is_empty()).collect();
    let mut named = false;
    let mut led = None;
    let mut options: Vec<PromptOption> = Vec::new();
    for part in &parts {
        let mut words: Vec<&str> = part.split_whitespace().collect();
        let pressed = words.first().is_some_and(|w| w.eq_ignore_ascii_case("press") || w.eq_ignore_ascii_case("hit"));
        if pressed {
            words.remove(0);
        }
        let bare = |word: &str| word.trim_matches(['[', ']', '(', ')', '<', '>', '\'', '"', ':', '=']).to_owned();
        let lower: Vec<String> = words.iter().take(3).map(|word| bare(word).to_ascii_lowercase()).collect();
        let lower: Vec<&str> = lower.iter().map(String::as_str).collect();
        let (taken, bytes) = match lower.as_slice() {
            ["any", "other", "key"] => (3, "\x1b".to_owned()),
            ["any", "key", ..] => (2, " ".to_owned()),
            ["enter" | "return" | "return/enter" | "enter/return" | "\u{23ce}" | "\u{21b5}", ..] => {
                (1, "\r".to_owned())
            }
            ["space" | "spacebar", ..] => (1, " ".to_owned()),
            ["esc" | "escape", ..] => (1, "\x1b".to_owned()),
            // The banner stops the program with this one by itself.
            [first, ..] if CTRL_C.contains(first) => continue,
            [letter, ..] if letter.len() == 1 && letter.chars().all(|c| c.is_ascii_alphabetic()) => (1, bare(words[0])),
            _ => return None,
        };
        named |= bytes.chars().all(|c| !c.is_ascii_alphabetic());
        let does = &words[taken..];
        let leads = does.first().is_some_and(|w| matches!(w.to_ascii_lowercase().as_str(), "to" | "=" | "-" | "for"));
        let does = &does[usize::from(leads)..];
        // `a tag` is no key called A.
        let article = !leads && !pressed && matches!(words[0], "a" | "A" | "I");
        let entered = does.first().is_some_and(|w| ENTERED.contains(&w.to_ascii_lowercase().as_str()));
        if article || entered || *led.get_or_insert(leads) != leads {
            return None;
        }
        let is_word = |word: &&str| word.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\''));
        // One key alone is only one when the line says to press it: `Enter password` names none.
        let told = leads || pressed || parts.len() > 1;
        if !told || !(1..=4).contains(&does.len()) || !does.iter().all(is_word) {
            return None;
        }
        let label = capitalized(&does.join(" "));
        let key_label = words[..taken].iter().map(|word| bare(word)).collect::<Vec<_>>().join(" ");
        options.push(PromptOption {
            spoken: tr_args_string("app.rex_prompt.label_by_key", &[("label", &label), ("key", &key_label)]),
            label,
            key_label,
            is_primary: bytes == "\r",
            action: PromptAction::Raw(bytes),
        });
    }
    let twice = |at: usize| options[..at].iter().any(|before| before.action == options[at].action);
    if !named || !(1..=4).contains(&options.len()) || (0..options.len()).any(twice) {
        return None;
    }
    if options.len() == 1 {
        options[0].is_primary = true;
    }
    Some(options)
}

fn capitalized(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("{}\u{2026}", collected.trim_end()) } else { collected }
}
