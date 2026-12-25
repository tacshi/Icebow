//! `Terminal`: shows a terminal program's output and sends what the user
//! types back to it.
//!
//! The view draws an emulator's lines with the platform's own text engine
//! (rows of text in a virtualized list, the theme's monospaced font), so it
//! works wherever NSH runs: the desktops, iOS, Android, the web and the
//! terminal backend. It runs no program itself: the app connects it to
//! one (a pseudo-terminal, a WebSocket, an SSH channel) with `write` and
//! `onData`.
//!
//! The emulator is NSH's own ([`VtEmulator`], on `vte`) unless a Rust app
//! gives the terminals below a [`TerminalEmulatorFactory`] with
//! `provide_context`, to use libghostty, `alacritty_terminal` or any other
//! through [`TerminalEmulator`]; NSH builds none of them. An app that wants
//! another program's whole view (its own renderer) registers it as a
//! native component instead (`docs/dev/embedding.md`).

mod emulator;
mod keys;
mod palette;
mod vt;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use nsh_core::{
    EventKind, EventPayload, PayloadValue,
    element::{Style, measure_text},
    platform::Lifecycle,
    prelude::*,
    time::{Instant, now, unix_ms},
};

pub use self::{
    emulator::{
        TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent,
        TerminalEmulatorFactory, TerminalLine, TerminalModes, TerminalRun, TerminalSize,
        TerminalStyle,
    },
    palette::{TerminalAnsi, TerminalPalette},
    vt::VtEmulator,
};
use crate::{input, theme};

/// How long the cursor shows and hides while blinking.
const CURSOR_BLINK: Duration = Duration::from_millis(530);
/// How long the cursor holds solid after typing or moving before blinking again.
const CURSOR_BLINK_HOLD: Duration = Duration::from_millis(500);

/// Whether the cursor blinks while the [`Terminal`] has the focus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum TerminalCursorBlink {
    /// Never blink: the cursor stays steady regardless of escape sequences.
    Off,
    /// Follow the program's cursor blink mode (`CSI ? 12 h/l`, DECSCUSR);
    /// steady when the program has not asked for a blinking cursor.
    #[default]
    Program,
    /// Blink by default while focused; programs may still request a steady
    /// cursor via `CSI ? 12 l` or DECSCUSR (`CSI 2/4/6 SP q`).
    On,
}

impl TerminalCursorBlink {
    fn resolves(self, program: Option<bool>) -> bool {
        match self {
            Self::Off => false,
            Self::Program => program.unwrap_or(false),
            Self::On => program.unwrap_or(true),
        }
    }
}

/// The terminal cursor's blinking: its opacity, driven natively by a looping
/// keyframe animation so each blink wakes no task and rebuilds no view.
#[derive(Clone, Copy)]
struct CursorBlink {
    opacity: AnimatedValue,
    run: Stored<Option<Animation>>,
}

impl CursorBlink {
    fn new() -> Self {
        Self {
            opacity: animated_value(1.0),
            run: stored(None),
        }
    }

    fn is_active(self) -> bool {
        self.run.try_with(|run| run.is_some()).unwrap_or(false)
    }

    /// Stops blinking and restores the cursor to full opacity so unfocused or
    /// steady cursors are never left hidden mid-cycle.
    fn stop(self) {
        let Some(prev) = self.run.try_with(Option::take) else {
            return;
        };
        if let Some(run) = prev {
            run.stop();
        }
        self.opacity.set(1.0);
    }

    /// Shows the cursor solid for `hold`, then alternates hidden/shown every
    /// [`CURSOR_BLINK`] (steady under reduced motion or in a TUI host, which
    /// draws its own cursor).
    fn start(self, hold: Duration) {
        if let Some(run) = self.run.replace(None) {
            run.stop();
        }
        self.opacity.set(1.0);
        if untracked(reduce_motion) || crate::terminal::is_terminal() {
            return;
        }
        let ms = |d: Duration| d.as_secs_f32() * 1000.0;
        let jump = Easing::Steps(1, StepPosition::JumpEnd);
        let frames = [
            Keyframe::at(0.0, 0.0).ease(jump),
            Keyframe::at(0.5, 1.0).ease(jump),
            Keyframe::at(1.0, 0.0),
        ];
        let blink = Animation::keyframes(
            &self.opacity,
            frames,
            KeyframeTiming::new(2.0 * ms(CURSOR_BLINK))
                .easing(Easing::Linear)
                .infinite()
                .frame_rate(20.0),
        );
        // A delay before the loop, not the keyframes' own: theirs would hold
        // the first keyframe, hidden.
        let run = Animation::sequence([Animation::delay(ms(hold)), blink]);
        run.start();
        self.run.replace(Some(run));
    }
}

/// The props of [`Terminal`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct TerminalProps {
    /// How many lines scrolled off the top are kept (default 1000).
    #[prop(default = 1000)]
    pub scrollback: Prop<u32>,
    /// The font family (default the theme's `font-mono`, else the
    /// system's monospaced font).
    pub font_family: Prop<Option<SharedString>>,
    /// The font size, in points (default 13).
    #[prop(default = Points(13.0))]
    pub font_size: Prop<Points>,
    /// The height of a row, in points (default 18).
    #[prop(default = Points(18.0))]
    pub line_height: Prop<Points>,
    /// What screen readers say the terminal is.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The Tailwind classes of the cursor, a box one cell wide over the
    /// cell it is at (its color, shape: `bg-foreground/60`, `w-0.5`).
    pub cursor_class: Prop<Option<SharedString>>,
    /// The style of the cursor, over `cursorClass`.
    #[prop(default)]
    pub cursor_style: Prop<Style>,
    /// Whether the cursor blinks while the terminal has focus (default
    /// [`TerminalCursorBlink::Program`]: follows DEC mode 12 and DECSCUSR).
    #[prop(default)]
    pub cursor_blink: Prop<TerminalCursorBlink>,
    /// Escape leaves the terminal while the program is on the main screen
    /// (a shell's prompt): it fires `Escape` for the app instead of going
    /// to the program. A full-screen program on the alternate screen (vim,
    /// less) still gets it. Default false: the program gets every Escape.
    #[prop(default)]
    pub leaves_on_escape: Prop<bool>,
    /// The emulator answers what the program asks of its terminal (where
    /// the cursor is, what kind of terminal it is) with `Data` (default
    /// true). Off where something else answers, as tmux and mosh do for
    /// the terminals that show their programs: then a program gets one
    /// answer a question however many views show it, and none again for
    /// what it asked before a view was shown.
    #[prop(default = true)]
    pub answers: Prop<bool>,
    /// Send what an input method composes as it changes, not only what it
    /// commits (default false): each letter of a word a phone's keyboard
    /// is still composing reaches the program as it is typed (another
    /// screen on the same session shows it), and a change to letters sent
    /// already (autocorrect, a suggestion, a cancel) sends backspaces and
    /// the new text. The composition is then not drawn at the cursor: the
    /// program echoes it. For keyboards that compose words; an input
    /// method that composes characters from letters (pinyin, kana) would
    /// send those letters and erase them.
    #[prop(default)]
    pub send_composing: Prop<bool>,
    /// Resizes the local emulator whenever the view's layout changes (default
    /// true). Turn off when a remote multiplexer owns the authoritative PTY
    /// grid (e.g. Rex): layout changes still emit `Resize(cols, rows)` so the
    /// caller knows the viewport capacity, while [`TerminalApi::set_grid_size`]
    /// and [`TerminalApi::restore_snapshot`] drive the emulator grid in lockstep
    /// with the server stream.
    #[prop(default = true)]
    pub auto_resize: Prop<bool>,
    /// Show output without taking keyboard focus or reporting user input.
    #[prop(default)]
    pub read_only: Prop<bool>,
    /// Default text, background and ANSI colors.
    pub palette: Prop<Option<TerminalPalette>>,
}

/// The events of a [`Terminal`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum TerminalEvent {
    /// Bytes for the program, as text: what the user typed or pasted, and
    /// the emulator's answers to the program's queries.
    #[args(data)]
    Data(SharedString),
    /// The terminal's size in cells changed (first once it is laid out):
    /// tell the program (a pseudo-terminal's window size).
    #[args(cols, rows)]
    Resize(u32, u32),
    /// Command-click on a character, with its byte offset in the rendered row.
    #[args(line, offset)]
    CommandClick(SharedString, u32),
    /// The program set the title.
    #[args(title)]
    TitleChange(SharedString),
    /// The program rang the bell.
    Bell,
    /// Escape was pressed at the main screen with `leavesOnEscape`: the
    /// program got nothing, the app takes it (puts the terminal away).
    Escape,
}

/// The methods of a [`Terminal`]'s ref.
pub struct TerminalApi {
    term: Term,
}

impl TerminalApi {
    /// Feeds raw program output bytes directly to the emulator without
    /// requiring each chunk to be valid UTF-8 (for example, PTY or SSH
    /// reads split mid-character or mid-escape sequence).
    pub fn write_bytes(&self, data: &[u8]) {
        self.term.write(data);
    }

    /// Pastes `text` into the terminal using the emulator's current
    /// bracketed-paste mode (stripping nested paste markers), scrolls to the
    /// active prompt, and emits [`TerminalEvent::Data`].
    pub fn paste(&self, text: &str) {
        self.term.paste(text);
    }

    /// Restores the underlying emulator from a serialized terminal snapshot
    /// (such as Ghostty's `GHOSTSNP` binary format), returning `Ok(Some(n))`
    /// with the number of bytes consumed when complete, `Ok(None)` when more
    /// bytes are needed, or `Err(())` when unsupported or malformed.
    pub fn restore_snapshot(&self, data: &[u8]) -> Result<Option<usize>, ()> {
        self.term.restore_snapshot(data)
    }

    /// Sets the emulator's authoritative grid size in cells (used when
    /// `auto_resize` is false and an in-band server resize arrives).
    pub fn set_grid_size(&self, cols: u16, rows: u16) {
        self.term.set_grid_size(TerminalSize::new(cols, rows));
    }

    /// The emulator's current grid size `(cols, rows)`.
    pub fn grid_size(&self) -> (u16, u16) {
        let emu = self.term.emu.borrow();
        let size = self.term.screen_size(emu.as_ref());
        (size.cols, size.rows)
    }

    /// Whether the emulator is currently in the alternate screen buffer (full-screen TUI such as
    /// `vim` or `htop`).
    pub fn alternate_screen(&self) -> bool {
        self.term.emu.borrow().modes().alternate_screen
    }

    /// Whether the program currently wants application cursor keys (DECCKM).
    pub fn application_cursor(&self) -> bool {
        self.term.emu.borrow().modes().application_cursor
    }

    /// Whether the cursor is actively blinking right now.
    pub fn cursor_blinking(&self) -> bool {
        self.term.blink.is_active()
    }
}

#[methods]
impl TerminalApi {
    /// Shows `data`, the program's output.
    pub fn write(&self, data: String) {
        self.term.write(data.as_bytes());
    }

    /// Clears the screen and the scrollback, as a reset (`ESC c`) does.
    pub fn reset(&self) {
        self.term.write(b"\x1bc");
    }

    /// The text of every line, scrollback and screen, one per line.
    pub fn text(&self) -> String {
        let emu = self.term.emu.borrow();
        (0..emu.line_count())
            .map(|i| emu.line(i).text().trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Takes keyboard focus once the input is mounted and laid out.
    /// Ignored while read-only.
    pub fn focus(&self) {
        self.term.focus();
    }

    /// Forgets what was typed into the terminal's hidden input, as Enter
    /// does: for an app that sends Enter to the program itself (a key bar),
    /// so a phone's keyboard composes only what is typed next.
    pub fn clear_input(&self) {
        self.term.clear_input();
    }

    /// Scrolls the terminal back to the active prompt/bottom and resumes
    /// following new output (used when an external key bar sends input).
    pub fn scroll_to_bottom(&self) {
        self.term.scroll_to_active(false);
    }
}

/// A safe `http://` or `https://` URL under the pointer while the platform link-open modifier is
/// held (`Cmd` on Apple platforms, `Ctrl`/`Cmd` elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HoveredLink {
    row: usize,
    start_col: usize,
    end_col: usize,
    style: TerminalStyle,
}

fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    let rest = if trimmed.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
        &trimmed[8..]
    } else if trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
        &trimmed[7..]
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.chars().any(char::is_whitespace)
}

/// Returns the byte range of the safe `http://` or `https://` URL covering byte `offset` in a
/// rendered terminal row, stripping trailing sentence punctuation and unbalanced closing brackets.
pub fn terminal_url_range(line: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    let start = line
        .to_ascii_lowercase()
        .rmatch_indices("http")
        .find_map(|(i, _)| {
            if i > offset {
                return None;
            }
            is_safe_http_url(line[i..].split_whitespace().next()?).then_some(i)
        })?;
    let mut url = line[start..]
        .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
        .next()?;
    loop {
        url = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let close = url.chars().next_back()?;
        let open = match close {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => break,
        };
        if url.matches(open).count() >= url.matches(close).count() {
            break;
        }
        url = &url[..url.len() - 1];
    }
    (offset < start + url.len() && is_safe_http_url(url)).then_some(start..start + url.len())
}

fn mod_click_held(modifiers: nsh_core::keymap::Modifiers) -> bool {
    if apple_keys() {
        modifiers.cmd
    } else {
        modifiers.ctrl || modifiers.cmd
    }
}

fn style_at_byte(runs: &[TerminalRun], byte_offset: usize) -> TerminalStyle {
    let mut at = 0usize;
    for run in runs {
        let next = at + run.text.len();
        if byte_offset < next {
            return run.style;
        }
        at = next;
    }
    TerminalStyle::default()
}

#[derive(Clone)]
struct Term {
    emu: Rc<RefCell<Box<dyn TerminalEmulator>>>,
    /// The emulator's answers go to the program ([`TerminalProps::answers`]).
    answers: Prop<bool>,
    /// Whether layout changes resize the local emulator ([`TerminalProps::auto_resize`]).
    auto_resize: Prop<bool>,
    /// The size in cells the emulator has, `None` before the first layout.
    size: Rc<Cell<Option<TerminalSize>>>,
    /// The size the latest layout gave while it waits to be applied, and
    /// when: a drag of the box's edge lays it out every frame.
    pending: Rc<Cell<Option<(TerminalSize, Instant)>>>,
    /// Whether the view was collapsed (`display: none`), so its first non-empty
    /// layout on reveal applies immediately without the drag settle delay.
    hidden: Rc<Cell<bool>>,
    /// Whether the scrollback list is pinned to the bottom so viewport resizes
    /// (such as restoring from fullscreen or keyboard show/hide) keep the active
    /// screen in view instead of exposing scrollback when the viewport shrinks.
    at_end: Rc<Cell<bool>>,
    /// Whether the user is currently dragging the scrollback list, so live
    /// output does not fight an active touch drag.
    dragging: Rc<Cell<bool>>,
    /// The component's owner: the wait for a pending size runs under it,
    /// not under whatever asked for the size (the effect that sizes the
    /// grid to a new font, which runs again and would cancel it).
    owner: Owner,
    rev: Signal<u64>,
    cx: Scope<TerminalEvent>,
    sink: ElementRef,
    rows: ElementRef,
    read_only: Prop<bool>,
    pending_focus: Rc<Cell<bool>>,
    sink_ready: Rc<Cell<bool>>,
    focused: Signal<bool>,
    /// What an input method is composing in the hidden input (empty
    /// before it shows any text), `None` when nothing is: drawn at the
    /// cursor, which is hidden while it lasts.
    composition: Signal<Option<String>>,
    /// Where the rows are in the terminal and how big, as last laid out:
    /// the hidden input goes on the cursor's cell.
    rows_frame: Signal<Bounds<Points>>,
    /// How many whole rows currently fit in [`Term::rows_frame`] (`0` before layout).
    viewport_rows: Memo<usize>,
    /// What of the hidden input's text was sent.
    sink_text: Rc<RefCell<SinkText>>,
    /// Controlled value of the hidden input, mirroring platform edits so
    /// [`Term::clear_input`] resets the native field via `MountItem::InputValue`
    /// with stale-edit `count` protection instead of unguarded `InsertText`.
    sink_value: Signal<String>,
    /// The URL currently hovered with the platform link-open modifier held.
    hovered_link: Signal<Option<HoveredLink>>,
    /// Native cursor blink animation controller.
    blink: CursorBlink,
}

/// What the hidden input's text held and what of it the program has, so
/// each change sends only what is new, and an input method's composition
/// only what it commits, once.
///
/// The platforms agree on the order of a composition's events, not on its
/// text: a composition that starts or changes is reported before the
/// change of the text holding it, and one that ends after the change of
/// the text it committed. iOS, Android, the web and, for some edits,
/// AppKit keep the composed text in the field's text; Windows, GPUI and
/// GTK report only committed text, sometimes a part while the rest goes on
/// composing. A composition carries no range of the field's text, so what
/// of a change is composed cannot be told apart from what is committed:
/// while a composition lasts nothing is sent, only the latest text is
/// kept, and its end sends what that text has that the program does not
/// (the commit, parts committed during it included; nothing when it was
/// cancelled).
///
/// With `live` ([`TerminalProps::send_composing`]), a change while it
/// composes is sent at once instead: what it adds, after a backspace for
/// each character it changed of what was sent (the input method rewrote
/// them). Only on platforms that keep the composed text in the field's
/// text; the others report no change while composing, so they send the
/// commit as before.
#[derive(Debug, Default)]
struct SinkText {
    /// The input's text up to what the program has.
    sent: String,
    /// An input method composes.
    composing: bool,
    /// The input's text last reported while it composes, until its end.
    pending: Option<String>,
    /// Composed text is sent as it changes.
    live: bool,
    /// Where in `sent` (in characters) the composition began: live, what
    /// was sent before it is never erased (an input method rewriting more
    /// than its composition, a suggestion for the whole input).
    composed_from: usize,
    /// What the hidden input held right before [`Term::clear_input`] asked the
    /// platform to empty it via `sink_value.set(String::new())`. Kept until
    /// the next edit reveals whether the platform accepted the empty value
    /// (new text starts fresh) or dropped it as stale because the user kept
    /// typing before it landed (new text extends `old`).
    emptied: Option<String>,
    /// Set when the platform announces a ranged `Backspace` (`start < end`)
    /// immediately before `ChangeText`, so a deletion racing with
    /// [`Term::clear_input`] still diffs against `emptied`.
    ranged_delete: bool,
}

/// What erases a character before the cursor (the Backspace key's byte).
const BACKSPACE: char = '\u{7f}';

impl SinkText {
    /// Marks the sink as being cleared after a line or control key was sent.
    /// Returns `true` when there was non-empty uncommitted text to clear.
    fn mark_cleared(&mut self) -> bool {
        if self.composing || self.sent.is_empty() {
            return false;
        }
        self.emptied = Some(std::mem::take(&mut self.sent));
        self.ranged_delete = false;
        true
    }

    /// Resolves any pending [`Self::emptied`] baseline against the newly
    /// reported native `text`.
    fn resolve_emptied(&mut self, text: &str, ranged_delete: bool) {
        if let Some(old) = self.emptied.take() {
            if (text != old && text.starts_with(old.as_str()))
                || (ranged_delete && text.len() < old.len() && old.starts_with(text))
            {
                self.sent = old;
            } else {
                self.sent.clear();
            }
        }
    }

    /// The input reported its text `text`: what to send of it.
    fn changed(&mut self, text: &str) -> String {
        if self.composing && self.live {
            let ranged_delete = std::mem::take(&mut self.ranged_delete);
            let had_emptied = self.emptied.is_some();
            self.resolve_emptied(text, ranged_delete);
            if had_emptied {
                self.composed_from = self.sent.chars().count();
            }
            return self.rewrite(text);
        }
        if self.composing {
            self.ranged_delete = false;
            self.pending = Some(text.to_owned());
            return String::new();
        }
        self.commit(text)
    }

    /// The input's text is `text` while composing, live: the program gets
    /// it exactly, a backspace for each character sent that it no longer
    /// has, then what it adds.
    fn rewrite(&mut self, text: &str) -> String {
        let shared = self
            .sent
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let sent = self.sent.chars().count();
        let keep = shared.max(self.composed_from.min(sent));
        let mut out: String = std::iter::repeat_n(BACKSPACE, sent - keep).collect();
        let from = text
            .char_indices()
            .nth(keep)
            .map_or(text.len(), |(at, _)| at);
        out.push_str(&text[from..]);
        text.clone_into(&mut self.sent);
        out
    }

    /// An input method's composition started or changed (`composing`), or
    /// ended: what to send, what the end committed.
    fn composed(&mut self, composing: bool) -> String {
        if composing && !self.composing {
            self.composed_from = self.sent.chars().count();
        }
        self.composing = composing;
        if composing {
            return String::new();
        }
        match self.pending.take() {
            Some(text) => self.commit(&text),
            None => String::new(),
        }
    }

    /// The input's committed text is `text`: what the program does not
    /// have yet. A hardware key that deletes is bound and sends its bytes;
    /// a software keyboard's Delete edits the text, a backspace for each
    /// character taken off its end. Any other text that does not start
    /// with what was sent (the platform's own reset) sends what follows
    /// the part they share.
    fn commit(&mut self, text: &str) -> String {
        let ranged_delete = std::mem::take(&mut self.ranged_delete);
        self.resolve_emptied(text, ranged_delete);
        // A software keyboard's Delete edits the text natively: one
        // backspace for each character it took off the end.
        if text.len() < self.sent.len() && self.sent.starts_with(text) {
            let removed = self.sent[text.len()..].chars().count();
            text.clone_into(&mut self.sent);
            return std::iter::repeat_n(BACKSPACE, removed).collect();
        }
        let shared: usize = self
            .sent
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        let mut typed = String::new();
        // An in-place suffix edit (e.g. keyboard autocorrect / replacement sharing a non-empty
        // prefix with what was already sent) must erase the replaced tail before sending the new
        // suffix, whereas a full platform reset (`shared == 0`) sends only the new text.
        if shared > 0 && shared < self.sent.len() {
            let removed = self.sent[shared..].chars().count();
            typed.extend(std::iter::repeat_n(BACKSPACE, removed));
        }
        typed.push_str(&text[shared..]);
        text.clone_into(&mut self.sent);
        typed
    }
}

/// How many rows the list shows for `emu` inside a viewport that fits `viewport_rows` lines.
///
/// When the emulator's screen is taller than the viewport (for example, watching a desktop-sized
/// remote Rex pane on a phone with `auto_resize(false)`), trailing empty rows below the active
/// content and cursor are trimmed so scrolling to the end keeps the prompt and caret in view
/// instead of landing in blank padding below the active lines.
fn displayed_line_count(emu: &dyn TerminalEmulator, viewport_rows: usize) -> usize {
    let total = emu.line_count();
    let screen_rows = emu.screen_size().unwrap_or_default().rows as usize;
    if viewport_rows == 0 || screen_rows <= viewport_rows || emu.modes().alternate_screen {
        return total;
    }
    let first_screen = total.saturating_sub(screen_rows);
    let cursor_end = first_screen + emu.cursor_position().row as usize + 1;
    // With scrollback above the screen, keep at least one viewport of screen rows so `clear`
    // still leaves a clean viewport; without scrollback, stop right after active content/cursor
    // so shrinking the viewport (e.g. keyboard open) never scrolls past the prompt into blanks.
    let floor_end = if first_screen > 0 {
        cursor_end.max(first_screen + viewport_rows)
    } else {
        cursor_end
    }
    .min(total);
    let mut end = total;
    while end > floor_end && emu.line(end - 1).runs.is_empty() {
        end -= 1;
    }
    end
}

impl Term {
    fn screen_size(&self, emu: &dyn TerminalEmulator) -> TerminalSize {
        emu.screen_size().or(self.size.get()).unwrap_or_default()
    }

    fn focus(&self) {
        if !self.read_only.get_untracked() {
            self.pending_focus.set(true);
            self.focus_if_ready();
        }
    }

    fn focus_if_ready(&self) {
        if self.pending_focus.get()
            && self.sink_ready.get()
            && self.sink.node().is_some()
            && !self.read_only.get_untracked()
            && self.rows_frame.get_untracked().size.width.0 > 0.0
            && self.rows_frame.get_untracked().size.height.0 > 0.0
        {
            self.pending_focus.set(false);
            self.sink.focus();
        }
    }

    fn blur(&self) {
        self.pending_focus.set(false);
        self.sink.blur();
    }

    /// Scrolls so the active prompt/cursor stays visible: normally the end of the displayed lines,
    /// or the cursor's row when a tall remote grid still has non-empty content below a visible
    /// cursor (such as a bottom status bar or alternate-screen TUI) that would push the cursor
    /// out of view.
    fn scroll_to_active(&self, allow_alt_screen: bool) {
        let viewport_rows = self.viewport_rows.get_untracked();
        let (displayed, cursor_line, alt_screen, screen_rows) = {
            let emu = self.emu.borrow();
            let alt = emu.modes().alternate_screen;
            let screen_rows = self.screen_size(emu.as_ref()).rows as usize;
            let displayed = displayed_line_count(emu.as_ref(), viewport_rows);
            let cursor_line = emu.cursor().and_then(|c| {
                let first_screen = emu.line_count().checked_sub(screen_rows)?;
                Some(first_screen + c.row as usize)
            });
            (displayed, cursor_line, alt, screen_rows)
        };
        if alt_screen {
            if allow_alt_screen
                && viewport_rows > 0
                && screen_rows > viewport_rows
                && let Some(cursor_line) = cursor_line
                && cursor_line >= viewport_rows
            {
                self.at_end.set(false);
                self.rows
                    .scroll_to_index(cursor_line as u32, Percentage(0.5), px(0.0), false);
            }
            return;
        }
        if let Some(cursor_line) = cursor_line
            && viewport_rows > 0
            && cursor_line < displayed.saturating_sub(viewport_rows)
        {
            self.at_end.set(false);
            self.rows
                .scroll_to_index(cursor_line as u32, Percentage(0.25), px(0.0), false);
            return;
        }
        self.at_end.set(true);
        self.rows.scroll_to_end(false);
    }

    fn restore_snapshot(&self, bytes: &[u8]) -> Result<Option<usize>, ()> {
        let outcome = self.emu.borrow_mut().restore_snapshot(bytes);
        if matches!(outcome, Ok(Some(_))) {
            self.rev.update(|r| *r += 1);
            self.scroll_to_active(true);
        }
        outcome
    }

    fn write(&self, bytes: &[u8]) {
        let events = {
            let mut emu = self.emu.borrow_mut();
            emu.feed(bytes);
            emu.take_events()
        };
        self.rev.update(|r| *r += 1);
        if self.at_end.get() && !self.dragging.get() {
            self.scroll_to_active(false);
        }
        for event in events {
            match event {
                TerminalEmulatorEvent::Title(t) => {
                    self.cx.emit(TerminalEvent::TitleChange(t.into()))
                }
                TerminalEmulatorEvent::Bell => self.cx.emit(TerminalEvent::Bell),
                TerminalEmulatorEvent::Reply(bytes) if self.answers.get_untracked() => {
                    self.send(&String::from_utf8_lossy(&bytes))
                }
                TerminalEmulatorEvent::Reply(_) => {}
            }
        }
    }

    fn send(&self, data: &str) {
        if !data.is_empty() {
            self.cx.emit(TerminalEvent::Data(data.to_owned().into()));
        }
    }

    // A read-only view still answers the program's queries through send().
    fn send_input(&self, data: &str) {
        if !self.read_only.get_untracked() && !data.is_empty() {
            self.scroll_to_active(false);
            if self.blink.is_active() {
                self.blink.start(CURSOR_BLINK_HOLD);
            }
            self.send(data);
        }
    }

    /// A layout gave the cells `size`. The first one (and the first layout
    /// after returning from `display: none`) applies at once; later ones wait
    /// until the size has held [`RESIZE_SETTLE`], so a drag (a split's handle,
    /// a window's edge) neither re-wraps the emulator and redraws every row nor
    /// has the program redraw its screen at each column it crosses: the rows
    /// are clipped to the box meanwhile, as terminals do.
    fn resize(&self, size: TerminalSize, immediate: bool) {
        if self.size.get().is_none() || immediate {
            self.pending.set(None);
            return self.apply_size(size);
        }
        if self.size.get() == Some(size) {
            self.pending.set(None);
            return;
        }
        let at = now() + RESIZE_SETTLE;
        if self.pending.replace(Some((size, at))).is_none() {
            self.resize_after(RESIZE_SETTLE);
        }
    }

    /// Applies the pending size once it has held, waiting again while it
    /// changed. The wait is the terminal's own: one made under an effect
    /// (a font change) went with that effect's next run, leaving the size
    /// pending, and no later layout started another.
    fn resize_after(&self, delay: Duration) {
        let term = self.clone();
        self.owner.run(|| {
            set_timeout(delay, move || {
                let Some((size, at)) = term.pending.get() else {
                    return;
                };
                let left = at.saturating_duration_since(now());
                if left.is_zero() {
                    term.pending.set(None);
                    term.apply_size(size);
                } else {
                    term.resize_after(left);
                }
            })
        });
    }

    fn set_grid_size(&self, size: TerminalSize) {
        if self.emu.borrow().screen_size() == Some(size) {
            return;
        }
        self.emu.borrow_mut().resize(size);
        self.rev.update(|r| *r += 1);
        if self.at_end.get() {
            self.scroll_to_active(false);
        }
    }

    fn apply_size(&self, size: TerminalSize) {
        // The first layout reports its size even when it is the one the
        // emulator starts at.
        if self.size.get() == Some(size) {
            return;
        }
        self.size.set(Some(size));
        if self.auto_resize.get_untracked() {
            self.emu.borrow_mut().resize(size);
            self.rev.update(|r| *r += 1);
        }
        if self.at_end.get() && !self.dragging.get() {
            self.scroll_to_active(false);
        }
        self.cx
            .emit(TerminalEvent::Resize(size.cols as u32, size.rows as u32));
    }

    /// The hidden input's text changed: sends what was typed, nothing while
    /// an input method composes ([`SinkText`]).
    fn sink_changed(&self, text: &str, live: bool) {
        let typed = {
            let mut sink = self.sink_text.borrow_mut();
            sink.live = live;
            sink.changed(text)
        };
        // Mirror the native edit into the controlled value signal so `Core`
        // sees the same text and emits no redundant `MountItem::InputValue`.
        self.sink_value.set(text.to_owned());
        self.send_input(&typed);
    }

    /// An input method's composition in the hidden input started, changed
    /// or ended: drawn at the cursor, hidden while it lasts; its end sends
    /// what it committed.
    fn sink_composed(&self, c: &Composition, live: bool) {
        // Sent as it changes, the program echoes it: not drawn as well.
        self.composition
            .set((c.composing && !live).then(|| c.text.clone()));
        if !self.read_only.get_untracked() && c.composing && !c.text.is_empty() {
            self.scroll_to_active(false);
        }
        let typed = {
            let mut sink = self.sink_text.borrow_mut();
            sink.live = live;
            sink.composed(c.composing)
        };
        self.send_input(&typed);
    }

    /// Empties the hidden input after a line or control key was sent: a
    /// phone's keyboard composes only what is typed next, not every line
    /// typed into the input before (run together, they read as one long word
    /// it offers to correct). Uses the controlled `sink_value` signal so the
    /// platform applies `MountItem::InputValue` with stale-edit `count`
    /// protection, never clobbering characters typed before the clear lands
    /// and never firing a re-entrant `handleEditingChanged:` during a mount
    /// batch.
    fn clear_input(&self) {
        if self.sink_text.borrow_mut().mark_cleared() {
            self.sink_value.set(String::new());
        }
    }

    /// A key the hidden input reported (a software keyboard's Delete on an
    /// empty input changes no text, or on iOS a ranged edit before
    /// `ChangeText`): a Backspace on an empty input erases on the program's
    /// side, unless it edits a composition.
    fn sink_key(&self, key: &str, range: Option<(usize, usize)>) {
        if key != "Backspace" {
            self.sink_text.borrow_mut().ranged_delete = false;
            return;
        }
        let mut sink = self.sink_text.borrow_mut();
        if sink.composing {
            return;
        }
        // When the platform reports a non-empty deletion range (`start < end`),
        // the native field still holds text and `on_change` will follow with
        // the exact deletion; do not double-send Backspace here.
        if let Some((start, end)) = range
            && start < end
        {
            sink.ranged_delete = true;
            return;
        }
        let empty = sink.sent.is_empty();
        drop(sink);
        if empty {
            self.send_input(&BACKSPACE.to_string());
        }
    }

    fn sink_key_event(&self, payload: &EventPayload) {
        let EventPayload::Map(fields) = payload else {
            return;
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value)
        };
        let Some(PayloadValue::Str(key)) = field("key") else {
            return;
        };
        let range = match (field("start"), field("end")) {
            (Some(PayloadValue::Number(start)), Some(PayloadValue::Number(end)))
                if *start >= 0.0 && *end >= *start =>
            {
                Some((*start as usize, *end as usize))
            }
            _ => None,
        };
        self.sink_key(key, range);
    }

    fn paste(&self, text: &str) {
        let bracketed = self.emu.borrow().modes().bracketed_paste;
        self.send_input(&keys::encode_paste(text, bracketed));
    }

    fn hit_cell(
        &self,
        position: Point<Points>,
        scroll_y: f32,
        cell_width: Points,
        line_height: Points,
    ) -> Option<(usize, String, usize)> {
        let frame = self.rows_frame.get_untracked();
        let x = position.x.0 - frame.origin.x.0;
        let y = position.y.0 - frame.origin.y.0;
        if x < 0.0
            || y < 0.0
            || x >= frame.size.width.0
            || y >= frame.size.height.0
            || cell_width.0 <= 0.0
            || line_height.0 <= 0.0
        {
            return None;
        }
        let row = ((y + scroll_y).max(0.0) / line_height.0) as usize;
        let col = (x / cell_width.0) as usize;
        let line: String = {
            let emu = self.emu.borrow();
            if row >= emu.line_count() {
                return None;
            }
            emu.line(row).runs.into_iter().map(|run| run.text).collect()
        };
        let mut end = 0;
        for (offset, ch) in line.char_indices() {
            end += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if col < end {
                return Some((row, line, offset));
            }
        }
        None
    }

    fn hovered_link_at_row_offset(&self, row: usize, offset: usize) -> Option<HoveredLink> {
        let runs = {
            let emu = self.emu.borrow();
            if row >= emu.line_count() {
                return None;
            }
            emu.line(row).runs
        };
        let line: String = runs.iter().map(|run| run.text.as_str()).collect();
        let range = terminal_url_range(&line, offset)?;
        let start_col = text_width(&line[..range.start]);
        let end_col = text_width(&line[..range.end]);
        (end_col > start_col).then(|| HoveredLink {
            row,
            start_col,
            end_col,
            style: style_at_byte(&runs, range.start),
        })
    }

    fn hovered_link_at_row_col(&self, row: usize, col: usize) -> Option<HoveredLink> {
        let line: String = {
            let emu = self.emu.borrow();
            if row >= emu.line_count() {
                return None;
            }
            emu.line(row).runs.into_iter().map(|run| run.text).collect()
        };
        let mut end = 0;
        for (offset, ch) in line.char_indices() {
            end += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if col < end {
                return self.hovered_link_at_row_offset(row, offset);
            }
        }
        None
    }

    fn set_hovered_link(&self, next: Option<HoveredLink>) {
        if self.hovered_link.get_untracked() != next {
            self.hovered_link.set(next);
        }
    }

    fn bind_keys(&self, leaves_on_escape: Prop<bool>) {
        let term = self.clone();
        effect(move || {
            if term.read_only.get() || !term.focused.get() {
                return;
            }
            for (keys, bytes) in keys::bindings(apple_keys()) {
                let term = term.clone();
                let is_escape = keys == "escape";
                on_key_with(
                    &keys,
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        repeat: true,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| {
                        let modes = term.emu.borrow().modes();
                        if is_escape && !modes.alternate_screen && leaves_on_escape.get_untracked()
                        {
                            term.cx.emit(TerminalEvent::Escape);
                            return;
                        }
                        let data = bytes.encode(modes);
                        term.send_input(&data);
                        if data == "\r" || data == "\x1b\r" {
                            term.clear_input();
                        }
                    },
                );
            }
        });
    }
}

/// How long a new size must hold before the terminal takes it.
const RESIZE_SETTLE: Duration = Duration::from_millis(80);

/// The CSS `font` shorthand `measure_text` takes.
fn font_css(family: &str, size: Points) -> String {
    let families = nsh_core::css_font_families(family);
    format!(
        "{}px {}",
        size.0,
        if families.is_empty() {
            "monospace"
        } else {
            &families
        }
    )
}

fn font_family(family: Option<SharedString>) -> SharedString {
    family
        .or_else(|| theme().font_mono.clone())
        .unwrap_or_else(|| "monospace".into())
}

/// How much the core grows the terminal's font sizes: the user's text size
/// (`fontScale`), 1 in a terminal (its Cells stay as they are).
fn text_scale() -> f32 {
    match crate::terminal::is_terminal() {
        true => 1.0,
        false => nsh_core::element::font_scale(),
    }
}

/// Sizes the grid to `frame`. A box with no room for one cell (a tab out of
/// the layout is laid out at nothing, a dock before its first layout at a
/// sliver) is no size to fit: the terminal keeps the grid it has, so hiding
/// it never shrinks the screen to one cell and resizes the program, and
/// showing it again needs no replay of the output.
fn fit_cells(term: &Term, frame: Bounds<Points>, cell_width: Points, line_height: Points) {
    if cell_width.0 <= 0.0 || line_height.0 <= 0.0 {
        return;
    }
    if frame.size.width < cell_width || frame.size.height < line_height {
        term.hidden.set(true);
        return;
    }
    let revealed = term.hidden.replace(false);
    let cols = (frame.size.width.0 / cell_width.0)
        .floor()
        .min(u16::MAX as f32) as u16;
    let rows = (frame.size.height.0 / line_height.0)
        .floor()
        .min(u16::MAX as f32) as u16;
    term.resize(TerminalSize::new(cols, rows), revealed);
}

fn foreground(props: TerminalProps) -> AdaptiveColor {
    props
        .palette
        .with(|palette| palette.as_ref().and_then(|p| p.foreground))
        .map_or_else(|| theme().foreground, AdaptiveColor::from)
}

/// A terminal: a program's output drawn with the platform's text engine,
/// the user's keys sent back to it. It owns the emulation, the scrollback
/// (scrolled like a list, following the end while the user is there), the
/// keyboard (text, arrows and control keys as the program expects them,
/// bracketed pastes) and its size in cells, and leaves the rest to the app:
/// the program and how bytes reach it, its background, padding and cursor
/// look. Colors are those the program asks for: the 16 ANSI colors in a
/// fixed palette (VS Code's terminal's), 256 and 24-bit colors as given; the default
/// foreground is the theme's `foreground`, the default background the
/// view's own.
///
/// Rust apps replace the emulator with [`TerminalEmulatorFactory`].
#[component(methods = TerminalApi)]
pub fn Terminal(props: TerminalProps, cx: Scope<TerminalEvent>) -> impl IntoElement {
    let size = TerminalSize::default();
    let scrollback = props.scrollback.get_untracked() as usize;
    let emu = match use_context::<TerminalEmulatorFactory>() {
        Some(factory) => factory.make(size, scrollback),
        None => Box::new(VtEmulator::new(size, scrollback)),
    };
    let family = move || font_family(props.font_family.get());
    let font = computed(move || font_css(&family(), props.font_size.get() * text_scale()));
    let cell_width = computed(move || measure_text(&font.get(), "0000000000") / 10.0);
    let lh = computed(move || crate::terminal::row_height(props.line_height.get() * text_scale()));
    let rows_frame = signal(Bounds::<Points>::default());
    let viewport_rows = computed(move || {
        let h = rows_frame.get().size.height.0;
        let row_h = lh.get().0;
        if h <= 0.0 || row_h <= 0.0 {
            return 0;
        }
        (h / row_h).floor().max(0.0) as usize
    });

    let term = Term {
        emu: Rc::new(RefCell::new(emu)),
        answers: props.answers,
        auto_resize: props.auto_resize,
        size: Rc::new(Cell::new(None)),
        pending: Rc::new(Cell::new(None)),
        hidden: Rc::new(Cell::new(false)),
        at_end: Rc::new(Cell::new(true)),
        dragging: Rc::new(Cell::new(false)),
        owner: Owner::current(),
        rev: signal(0),
        cx,
        sink: element_ref(),
        rows: element_ref(),
        read_only: props.read_only,
        pending_focus: Rc::default(),
        sink_ready: Rc::default(),
        focused: signal(false),
        composition: signal(None),
        rows_frame,
        viewport_rows,
        sink_text: Rc::default(),
        sink_value: signal(String::new()),
        hovered_link: signal(None),
        blink: CursorBlink::new(),
    };
    cx.methods(TerminalApi { term: term.clone() });
    term.bind_keys(props.leaves_on_escape);
    {
        let term = term.clone();
        effect(move || {
            if term.read_only.get() {
                term.blur();
                untracked(|| {
                    term.focused.set(false);
                    term.composition.set(None);
                });
                *term.sink_text.borrow_mut() = SinkText::default();
                term.sink_value.set(String::new());
            }
        });
    }

    {
        let cleanup_blink = term.blink;
        let term = term.clone();
        let cursor_blink = props.cursor_blink;
        let last_pos = Cell::new(Option::<(usize, u16)>::None);
        effect(move || {
            let focused = term.focused.get();
            let app_active = lifecycle() == Lifecycle::Active;
            let reduced = reduce_motion();
            let mode = cursor_blink.get();
            let composing = term.composition.with(Option::is_some);
            let visible_box = term
                .rows_frame
                .with(|frame| frame.size.width.0 > 0.0 && frame.size.height.0 > 0.0);
            term.rev.get();
            let state = untracked(|| {
                if !focused || !app_active || reduced || composing || !visible_box {
                    return None;
                }
                let emu = term.emu.borrow();
                let cursor = emu.cursor()?;
                if !mode.resolves(cursor.blinking) {
                    return None;
                }
                let first_screen = emu
                    .line_count()
                    .checked_sub(term.screen_size(emu.as_ref()).rows as usize)?;
                Some((first_screen + cursor.row as usize, cursor.col))
            });
            match state {
                None => {
                    last_pos.set(None);
                    term.blink.stop();
                }
                Some(pos) => {
                    let prev = last_pos.replace(Some(pos));
                    if !term.blink.is_active() || prev != Some(pos) {
                        let hold = if prev.is_some() {
                            CURSOR_BLINK_HOLD
                        } else {
                            CURSOR_BLINK
                        };
                        term.blink.start(hold);
                    }
                }
            }
        });
        cleanup(move || cleanup_blink.stop());
    }

    {
        let term = term.clone();
        effect(move || {
            let (cw, lh) = (cell_width.get(), lh.get());
            fit_cells(&term, term.rows_frame.get_untracked(), cw, lh);
        });
    }
    {
        let term = term.clone();
        effect(move || {
            term.rev.get();
            untracked(|| {
                let Some(current) = term.hovered_link.get_untracked() else {
                    return;
                };
                if term.hovered_link_at_row_col(current.row, current.start_col) != Some(current) {
                    term.set_hovered_link(None);
                }
            });
        });
    }

    let count = {
        let term = term.clone();
        move || {
            term.rev.get();
            let viewport_rows = term.viewport_rows.get();
            displayed_line_count(term.emu.borrow().as_ref(), viewport_rows)
        }
    };
    let row_term = term.clone();
    let touched = Rc::new(Cell::new(f64::MIN));
    let (wheeled, dragged, drag_ended_at) = (touched.clone(), touched.clone(), touched.clone());
    let seen_scroll = Cell::new((0.0_f32, 0.0_f32, 0.0_f32));
    let scroll_at_end = term.at_end.clone();
    let drag_start = term.dragging.clone();
    let drag_end = term.dragging.clone();
    let scroll_dragging = term.dragging.clone();
    let scroll_y = Rc::new(Cell::new(0.0));
    let press_scroll_y = scroll_y.clone();
    let move_scroll_y = scroll_y.clone();
    let scroll_term = term.clone();
    let rows = list(count, move |at| {
        row(row_term.clone(), props, font, cell_width, lh, at)
    })
    .element_ref(&term.rows)
    .follow_end(move || lh.get() * 2.0)
    .estimated_item_size(lh.get_untracked())
    .on_wheel(move |_: &WheelEvent| wheeled.set(unix_ms()))
    .on_scroll_drag_start(move |_: &Point<Points>| {
        drag_start.set(true);
        dragged.set(unix_ms());
    })
    .on_scroll_drag_end(move |_: &Point<Points>| {
        drag_end.set(false);
        drag_ended_at.set(unix_ms());
    })
    .on_scroll(move |moved: &ScrollEvent| {
        let content_h = moved.content_size.height.0;
        let view_h = moved.size.height.0;
        let end = (content_h - view_h).max(0.0);
        let at = moved.offset.y.0;
        scroll_y.set(at);
        let (prev_y, prev_content_h, prev_view_h) = seen_scroll.replace((at, content_h, view_h));
        if (at - prev_y).abs() > 0.5 {
            scroll_term.set_hovered_link(None);
        }
        let went_up = at < prev_y - 1.0;
        let same_geometry =
            (content_h - prev_content_h).abs() <= 0.5 && (view_h - prev_view_h).abs() <= 0.5;
        let by_person = scroll_dragging.get() || unix_ms() - touched.get() < 600.0;
        let threshold = lh.get_untracked().0 * 2.0;
        if went_up && (by_person || (same_geometry && end - at > threshold)) {
            scroll_at_end.set(false);
        } else if end - at <= threshold {
            scroll_at_end.set(true);
        } else if scroll_dragging.get() {
            scroll_at_end.set(false);
        }
    })
    // A tap on the lines reaches the press that focuses the sink, while
    // the keyboard shows for another input or for the terminal itself: a
    // scroll view's tap otherwise only dismisses the keyboard (iOS,
    // Android), so the terminal never got it.
    .keyboard_taps(KeyboardTaps::Always);

    let (layout_term, press_term, move_term, leave_term, cursor_term) = (
        term.clone(),
        term.clone(),
        term.clone(),
        term.clone(),
        term.clone(),
    );
    view()
        .overflow_hidden()
        .font_family(family)
        .text_size(move || Length::from(props.font_size.get()))
        .text_color(move || foreground(props))
        .style_when(
            move || cursor_term.hovered_link.get().is_some(),
            |s| s.cursor(Cursor::Pointer),
        )
        .on_mouse_move(move |event: &MouseEvent| {
            let next = if mod_click_held(event.modifiers) {
                move_term
                    .hit_cell(
                        event.position,
                        move_scroll_y.get(),
                        cell_width.get_untracked(),
                        lh.get_untracked(),
                    )
                    .and_then(|(row, _, offset)| move_term.hovered_link_at_row_offset(row, offset))
            } else {
                None
            };
            move_term.set_hovered_link(next);
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            leave_term.set_hovered_link(None);
        })
        .on_press(move |event: &PressEvent| {
            press_term.focus();
            if !mod_click_held(event.modifiers) || event.clicks != 1 {
                return;
            }
            if let Some((_, line, offset)) = press_term.hit_cell(
                event.position,
                press_scroll_y.get(),
                cell_width.get_untracked(),
                lh.get_untracked(),
            ) {
                press_term
                    .cx
                    .emit(TerminalEvent::CommandClick(line.into(), offset as u32));
            }
        })
        // A press focuses the sink: Tab goes to the sink, not to the box.
        .focusable(false)
        // On a computer the sink is the field screen readers use: the box that takes presses is
        // no button of theirs, which would hold the lines as its name, and the lines read as text.
        .when(is_desktop(), |v| v.accessible(false))
        // The cells fill the box inside the app's padding.
        .child(
            // One selectable area: a drag selects across the lines.
            rows.selectable(true)
                .bg(move || {
                    props
                        .palette
                        .with(|palette| palette.as_ref().and_then(|p| p.background))
                        .map_or(AdaptiveColor::TRANSPARENT, AdaptiveColor::from)
                })
                .flex_1()
                .min_h(px(0.0))
                .on_layout(move |b: &Bounds<Points>| {
                    let prev = layout_term.rows_frame.get_untracked();
                    if prev != *b {
                        layout_term.rows_frame.set(*b);
                    }
                    layout_term.focus_if_ready();
                    let row_h = lh.get_untracked();
                    fit_cells(
                        &layout_term,
                        *b,
                        cell_width.get_untracked(),
                        row_h,
                    );
                    let height_changed = (prev.size.height.0 - b.size.height.0).abs() > 0.5;
                    if height_changed && b.size.height >= row_h && !layout_term.dragging.get() {
                        let is_alt = layout_term.emu.borrow().modes().alternate_screen;
                        if is_alt {
                            layout_term.scroll_to_active(true);
                        } else if layout_term.at_end.get() {
                            layout_term.scroll_to_active(false);
                        }
                    }
                }),
        )
        .child(when(
            move || !props.read_only.get(),
            move || sink(term.clone(), props, cell_width, lh),
        ))
}

/// Line `at`: its runs, and the cursor when it is on it.
fn row(
    term: Term,
    props: TerminalProps,
    font: Memo<String>,
    cell_width: Memo<Points>,
    lh: Memo<Points>,
    at: Position,
) -> impl IntoElement {
    let line = {
        let term = term.clone();
        computed(move || {
            term.rev.get();
            term.emu.borrow().line(at.index())
        })
    };
    // The column of the cursor, shown or hidden, when it is on this line:
    // where an input method's composition is drawn (nowhere, so not drawn,
    // while the emulator has fewer lines than the screen's rows).
    let caret = {
        let term = term.clone();
        computed(move || {
            term.rev.get();
            let emu = term.emu.borrow();
            let first_screen = emu
                .line_count()
                .checked_sub(term.screen_size(emu.as_ref()).rows as usize)?;
            let at_cursor = emu.cursor_position();
            (at.index() == first_screen + at_cursor.row as usize).then_some(at_cursor.col)
        })
    };
    let blink_opacity = term.blink.opacity;
    let composition = term.composition;
    // The composition on this line.
    let composing = computed(move || {
        caret.get()?;
        composition.get().filter(|text| !text.is_empty())
    });
    let hovered_link = term.hovered_link;
    let cursor = computed(move || {
        // Hidden while an input method composes: a composition carries no
        // caret of its own, so no column would be where its caret is.
        if props.read_only.get() || composition.with(Option::is_some) {
            return None;
        }
        term.rev.get();
        let emu = term.emu.borrow();
        let rows = term.screen_size(emu.as_ref()).rows;
        let first_screen = emu.line_count().checked_sub(rows as usize)?;
        let cursor = emu.cursor()?;
        (at.index() == first_screen + cursor.row as usize).then_some(cursor.col)
    });
    let row_link = computed(move || hovered_link.get().filter(|link| link.row == at.index()));
    view()
        .h(move || Length::from(lh.get()))
        .overflow_hidden()
        .justify_center()
        // The line's cells, made again when the line changes, straight in
        // the row (no layer of their own: a row of a busy terminal is made
        // again on every write, so each node here is work per update).
        // First the cells' backgrounds, which fill the whole row as a
        // terminal's do (a span's background would only cover the glyphs'
        // ink), then the text, placed by cell as the backgrounds and the
        // cursor are: a font's own advances drift off the grid (a wide
        // character's is rarely two cells, and the text engine spaces CJK
        // from Latin), so the line is drawn as segments, each at its
        // column. One selection runs across them, and a copy gives the
        // line whole.
        .child(dynamic(move || {
            let cw = cell_width.get().0;
            let font = font.get();
            let line = line.get();
            props.palette.with(|palette| {
                let palette = palette.as_ref().unwrap_or(&DEFAULT_PALETTE);
                let mut cells = backgrounds(&line, cw, palette);
                let parts = segments(&line, cw, |g| advance(&font, g));
                if parts.is_empty() {
                    // An empty line keeps its empty text: a blank line stays in
                    // a copy. Screen readers skip it.
                    cells.push(
                        text("")
                            .select_text()
                            .accessibility_elements_hidden(true)
                            .into_element(),
                    );
                    return cells;
                }
                cells.extend(parts.into_iter().enumerate().map(|(i, part)| {
                    let (x, spacing) = (part.x, part.spacing);
                    segment_view(part.runs, palette)
                        .select_text()
                        .whitespace_nowrap()
                        .when(i > 0, |t| t.continues_text(true))
                        .absolute()
                        .left(px(x))
                        .when(spacing != 0.0, |t| t.letter_spacing(px(spacing)))
                        .style_when(
                            move || row_link.get().is_some(),
                            |s| s.cursor(Cursor::Pointer),
                        )
                        .into_element()
                }));
                cells
            })
        }))
        // Underline a URL under the pointer while the link-open modifier is held.
        .child(when(
            move || row_link.get().is_some(),
            move || {
                view()
                    .absolute()
                    .left(move || {
                        let start = row_link.get().map_or(0, |link| link.start_col);
                        Length::from(cell_width.get() * start as f32)
                    })
                    .w(move || {
                        let cols = row_link
                            .get()
                            .map_or(0, |link| link.end_col.saturating_sub(link.start_col));
                        Length::from(cell_width.get() * cols as f32)
                    })
                    .top(move || {
                        let row_h = lh.get().0;
                        let font_h = props.font_size.get().0 * text_scale();
                        let under = (row_h / 2.0 + font_h * 0.45).min(row_h - 1.0).max(0.0);
                        Length::from(px(under))
                    })
                    .h(px(1.0))
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
                    .test_id("terminal-link-underline")
                    .bg(move || {
                        let style =
                            row_link.get().map_or_else(TerminalStyle::default, |link| link.style);
                        props.palette.with(|palette| {
                            let palette = palette.as_ref().unwrap_or(&DEFAULT_PALETTE);
                            colors_with_contrast(style, palette, true)
                                .0
                                .unwrap_or_else(|| foreground(props))
                        })
                    })
            },
        ))
        // What an input method is composing, over the cells from the cursor
        // on, underlined as platforms mark it, on the theme's background.
        .child(when(
            move || composing.with(Option::is_some),
            move || {
                view()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(move || Length::from(cell_width.get() * caret.get().unwrap_or(0) as f32))
                    .justify_center()
                    .bg(move || {
                        props
                            .palette
                            .with(|palette| palette.as_ref().and_then(|p| p.background))
                            .map_or_else(|| theme().background, AdaptiveColor::from)
                    })
                    .pointer_events(PointerEvents::None)
                    .child(
                        text(move || SharedString::from(composing.get().unwrap_or_default()))
                            .underline(),
                    )
            },
        ))
        .child(when(
            move || cursor.get().is_some(),
            move || {
                view()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(move || Length::from(cell_width.get() * cursor.get().unwrap_or(0) as f32))
                    .w(move || Length::from(cell_width.get()))
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
                    .test_id("terminal-cursor")
                    .app_class(props.cursor_class)
                    .inline_style(props.cursor_style)
                    .bind_opacity(&blink_opacity)
            },
        ))
}

/// A piece of a line drawn as one text, at `x` in the row.
#[derive(Debug, PartialEq)]
struct Segment {
    /// Where it starts, in points from the row's start.
    x: f32,
    /// Letter spacing that makes each of its characters as wide as its
    /// cells (wide characters), else none.
    spacing: f32,
    /// Its runs, in the line's styles.
    runs: Vec<TerminalRun>,
}

/// `line` as segments placed by cell, `cell` points wide. A cell's text
/// is a character with a width and the zero-width ones after it (as
/// [`text_width`] counts the line's columns): the cells one wide that the
/// font draws one cell wide go in one segment from where they start (in
/// whatever styles), and each stretch of other cells of one advance (as
/// `advance` measures a cell's text) in a segment of its own, letter-spaced
/// to their cells and centered in them: wide characters, and narrow ones
/// the font draws wider or narrower than a cell (box drawing or block
/// elements from a fallback font), which would push the rest of the line
/// off the grid. ASCII is taken to be a cell wide, unmeasured. A cell
/// ending in a zero-width joiner ends its segment, so characters the font
/// would join into one glyph keep the cells the emulator gave them.
fn segments(line: &TerminalLine, cell: f32, mut advance: impl FnMut(&str) -> f32) -> Vec<Segment> {
    use unicode_width::UnicodeWidthChar;
    // A segment's kind: a cell wide as drawn, or `cells` wide drawn at
    // one advance (in hundredths of a point, so equal advances compare
    // equal).
    #[derive(PartialEq, Clone, Copy)]
    enum Kind {
        Narrow,
        Fitted { advance: i32, cells: usize },
    }
    let mut out: Vec<(Kind, bool, Segment)> = Vec::new();
    let mut col = 0usize;
    for run in &line.runs {
        // The run's cells: each character with a width, and the zero-width
        // ones after it.
        let mut cells: Vec<&str> = Vec::new();
        let mut start = 0;
        for (i, c) in run.text.char_indices() {
            if i > start && c.width().unwrap_or(0) > 0 {
                cells.push(&run.text[start..i]);
                start = i;
            }
        }
        if start < run.text.len() {
            cells.push(&run.text[start..]);
        }
        for g in cells {
            let width = text_width(g);
            let kind = if width < 2 && g.is_ascii() {
                Kind::Narrow
            } else {
                let drawn = advance(g);
                if width < 2 && (drawn - cell).abs() <= cell * 0.01 {
                    Kind::Narrow
                } else {
                    Kind::Fitted {
                        advance: (drawn * 100.0).round() as i32,
                        cells: width.max(1),
                    }
                }
            };
            let open = matches!(out.last(), Some((k, closed, _)) if *k == kind && !closed);
            if !open {
                let (x, spacing) = match kind {
                    Kind::Narrow => (cell * col as f32, 0.0),
                    Kind::Fitted { advance, cells } => {
                        let spacing = cells as f32 * cell - advance as f32 / 100.0;
                        (cell * col as f32 + spacing / 2.0, spacing)
                    }
                };
                out.push((
                    kind,
                    false,
                    Segment {
                        x,
                        spacing,
                        runs: Vec::new(),
                    },
                ));
            }
            let (_, closed, segment) = out.last_mut().expect("a segment");
            match segment.runs.last_mut() {
                Some(last) if last.style == run.style => last.text.push_str(g),
                _ => segment.runs.push(TerminalRun::new(g, run.style)),
            }
            *closed = kind != Kind::Narrow && g.ends_with('\u{200D}');
            col += width;
        }
    }
    out.into_iter().map(|(_, _, segment)| segment).collect()
}

nsh_core::pooled_thread_local! {
    /// Graphemes' advances by font, as the platform's text engine measures
    /// them.
    static ADVANCES: RefCell<HashMap<(String, String), f32>> = RefCell::new(HashMap::new());
}

/// How wide `font` draws `grapheme`, in points (measured once).
fn advance(font: &str, grapheme: &str) -> f32 {
    let key = (font.to_owned(), grapheme.to_owned());
    if let Some(width) = ADVANCES.with_borrow(|a| a.get(&key).copied()) {
        return width;
    }
    let width = measure_text(font, grapheme).0;
    ADVANCES.with_borrow_mut(|a| a.insert(key, width));
    width
}

/// How many cells `text` takes (a wide character two).
fn text_width(text: &str) -> usize {
    use unicode_width::UnicodeWidthChar;
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Whether `c` is a block-element / mosaic graphic glyph (such as half-blocks `▀`/`▄` used to
/// render pixel art and logos with adjacent 24-bit RGB foreground and background colors).
fn is_block_graphic(c: char) -> bool {
    matches!(c, '\u{2580}'..='\u{259F}' | '\u{1FB00}'..='\u{1FB3B}')
}

/// Whether `text` is drawn purely from block-element graphics (and whitespace), where forcing
/// WCAG text contrast between `fg` and `bg` would distort adjacent pixel colors.
fn is_graphic_run(text: &str) -> bool {
    let mut saw_graphic = false;
    for c in text.chars() {
        if c.is_whitespace() {
            continue;
        }
        if !is_block_graphic(c) {
            return false;
        }
        saw_graphic = true;
    }
    saw_graphic
}

const DEFAULT_PALETTE: TerminalPalette = TerminalPalette {
    foreground: None,
    background: None,
    ansi: None,
};

/// A run's text and cell colors, `None` the defaults, swapped when it is
/// inverse (the palette falls back to the theme, in either appearance). Text of
/// a color of its own keeps [`LEAST_CONTRAST`] with its cell, or with the
/// default background where the cell has none, in each appearance.
fn colors(
    s: TerminalStyle,
    palette: &TerminalPalette,
) -> (Option<AdaptiveColor>, Option<AdaptiveColor>) {
    colors_with_contrast(s, palette, true)
}

fn colors_with_contrast(
    s: TerminalStyle,
    palette: &TerminalPalette,
    enforce_contrast: bool,
) -> (Option<AdaptiveColor>, Option<AdaptiveColor>) {
    let theme = theme();
    let default_fg = palette
        .foreground
        .map_or(theme.foreground, AdaptiveColor::from);
    let default_bg = palette
        .background
        .map_or(theme.background, AdaptiveColor::from);
    colors_for_theme_with_palette(s, default_fg, default_bg, palette, enforce_contrast)
}

#[cfg(test)]
fn colors_for_theme(
    s: TerminalStyle,
    default_fg: AdaptiveColor,
    default_bg: AdaptiveColor,
    enforce_contrast: bool,
) -> (Option<AdaptiveColor>, Option<AdaptiveColor>) {
    colors_for_theme_with_palette(s, default_fg, default_bg, &DEFAULT_PALETTE, enforce_contrast)
}

fn colors_for_theme_with_palette(
    s: TerminalStyle,
    default_fg: AdaptiveColor,
    default_bg: AdaptiveColor,
    palette: &TerminalPalette,
    enforce_contrast: bool,
) -> (Option<AdaptiveColor>, Option<AdaptiveColor>) {
    let map = |c| adaptive(c, palette);
    let (fg, bg) = (s.fg.map(map), s.bg.map(map));
    let (fg, bg) = match s.inverse {
        false => (fg, bg),
        true => (Some(bg.unwrap_or(default_bg)), Some(fg.unwrap_or(default_fg))),
    };
    let fg = if enforce_contrast {
        let under = bg.unwrap_or(default_bg);
        fg.map(|fg| AdaptiveColor {
            light: readable(fg.light, under.light),
            dark: readable(fg.dark, under.dark),
        })
    } else {
        fg
    };
    (fg, bg)
}

/// The cells' backgrounds in `line`, `cell` points wide: a box under each
/// run with a background of its own, none for the others.
fn backgrounds(line: &TerminalLine, cell: f32, palette: &TerminalPalette) -> Vec<AnyElement> {
    let mut col = 0usize;
    let mut boxes = Vec::new();
    for run in &line.runs {
        let cols = text_width(&run.text);
        if let (_, Some(bg)) = colors(run.style, palette) {
            boxes.push(
                view()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(cell * col as f32))
                    .w(px(cell * cols as f32))
                    .bg(bg)
                    .pointer_events(PointerEvents::None)
                    .into_element(),
            );
        }
        col += cols;
    }
    boxes
}

/// A segment's text: its runs as spans, or a lone run's text and style on
/// the text itself (a node fewer). A dim or hidden lone run stays a span,
/// so its opacity is its glyphs' and not a selection's over them.
fn segment_view(mut runs: Vec<TerminalRun>, palette: &TerminalPalette) -> Text {
    if runs.len() == 1 && !runs[0].style.dim && !runs[0].style.hidden {
        let run = runs.pop().expect("one run");
        let graphic = is_graphic_run(&run.text);
        return styled(text(run.text), run.style, palette, !graphic);
    }
    text("").children(
        runs.into_iter()
            .map(|run| run_view(run, palette))
            .collect::<Vec<_>>(),
    )
}

/// `el` in a run's style: its colors, weight, slant and lines.
fn styled(
    mut el: Text,
    s: TerminalStyle,
    palette: &TerminalPalette,
    enforce_contrast: bool,
) -> Text {
    if let (Some(fg), _) = colors_with_contrast(s, palette, enforce_contrast) {
        el = el.text_color(fg);
    }
    if s.bold {
        el = el.font_weight(FontWeight::BOLD);
    }
    if s.italic {
        el = el.italic();
    }
    if s.underline {
        el = el.underline();
    }
    if s.strikethrough {
        el = el.line_through();
    }
    el
}

fn run_view(run: TerminalRun, palette: &TerminalPalette) -> AnyElement {
    let s = run.style;
    let graphic = is_graphic_run(&run.text);
    let mut el = styled(text(run.text), s, palette, !graphic);
    if s.dim || s.hidden {
        el = el.opacity(if s.hidden { 0.0 } else { 0.6 });
    }
    el.into_element()
}

/// The 16 ANSI colors in light appearance: VS Code's terminal's for its
/// light themes.
const ANSI_LIGHT: [u32; 16] = [
    0x000000, 0xcd3131, 0x107c10, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555, 0x666666,
    0xcd3131, 0x14ce14, 0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5,
];

/// The 16 ANSI colors in dark appearance: VS Code's terminal's for its
/// dark themes, bright white white.
const ANSI_DARK: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666,
    0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
];

/// Default 16 ANSI colors used by [`TerminalAnsi::default`].
const ANSI: [u32; 16] = ANSI_DARK;

/// The contrast text keeps with its cell: WCAG's AA for body text, which
/// VS Code's terminal keeps by default.
const LEAST_CONTRAST: f32 = 4.5;

/// `c` in light appearance and in dark (or the explicit palette override).
fn adaptive(c: TerminalColor, palette: &TerminalPalette) -> AdaptiveColor {
    if let (TerminalColor::Indexed(n @ 0..=15), Some(ansi)) = (c, &palette.ansi) {
        return AdaptiveColor::from(ansi.0[n as usize]);
    }
    AdaptiveColor::new(color(c, &ANSI_LIGHT), color(c, &ANSI_DARK))
}

/// `c`, with `ansi` the 16 ANSI colors.
fn color(c: TerminalColor, ansi: &[u32; 16]) -> Hsla {
    let hex = match c {
        TerminalColor::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
        TerminalColor::Indexed(n) => indexed(n, ansi),
    };
    nsh_core::color::rgb(hex).into()
}

/// `fg`, or where it reads poorly on `bg`, the nearest of its hue and
/// saturation that keeps [`LEAST_CONTRAST`] with it: darker or lighter,
/// whichever needs the smaller change, else black or white, whichever
/// reads better.
fn readable(fg: Hsla, bg: Hsla) -> Hsla {
    if fg.contrast_ratio(bg) >= LEAST_CONTRAST {
        return fg;
    }
    let reads = |l: f32| fg.lightness(l).contrast_ratio(bg) >= LEAST_CONTRAST;
    // The lightness nearest `fg`'s toward `end` that reads: a color's
    // luminance grows with its lightness, so on the way the contrast falls
    // until it passes `bg`'s, then grows: it starts to read once.
    let nearest = |end: f32| {
        if !reads(end) {
            return None;
        }
        let (mut near, mut far) = (fg.l, end);
        for _ in 0..16 {
            let mid = (near + far) / 2.0;
            if reads(mid) {
                far = mid;
            } else {
                near = mid;
            }
        }
        Some(far)
    };
    let l = match (nearest(0.0), nearest(1.0)) {
        (Some(dark), Some(light)) if fg.l - dark <= light - fg.l => dark,
        (Some(_), Some(light)) | (None, Some(light)) => light,
        (Some(dark), None) => dark,
        (None, None) => {
            let (black, white) = (fg.lightness(0.0), fg.lightness(1.0));
            if black.contrast_ratio(bg) >= white.contrast_ratio(bg) {
                0.0
            } else {
                1.0
            }
        }
    };
    fg.lightness(l)
}

/// The 256-color palette: the 16 ANSI colors (`ansi`), a 6×6×6 cube, 24
/// grays.
fn indexed(n: u8, ansi: &[u32; 16]) -> u32 {
    match n {
        0..=15 => ansi[n as usize],
        16..=231 => {
            let n = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v as u32 * 40 };
            level(n / 36) << 16 | level(n / 6 % 6) << 8 | level(n % 6)
        }
        _ => {
            let v = 8 + (n - 232) as u32 * 10;
            v << 16 | v << 8 | v
        }
    }
}

/// The input that takes the keyboard: text and pastes (the keys with no
/// text are bound while it has the focus, [`Term::bind_keys`]). It sits on
/// the cursor's cell, so an input method opens its candidates at the
/// cursor; the composition is drawn by the cursor's row. It stays a point
/// wide: what was typed stays in it (it is never emptied, which would end
/// an input method's composition; [`SinkText`] sends what is new), and a
/// narrow input scrolls its end, where the composition is, to its one
/// point.
fn sink(
    term: Term,
    props: TerminalProps,
    cell_width: Memo<Points>,
    lh: Memo<Points>,
) -> impl IntoElement {
    let (change, compose, paste, focus, blur, submit, key) = (
        term.clone(),
        term.clone(),
        term.clone(),
        term.clone(),
        term.clone(),
        term.clone(),
        term.clone(),
    );
    // The cursor's cell in the terminal's points: the rows end at the
    // bottom of their frame (the list follows the end), what is left of a
    // row's height above them. On touch devices the software keyboard and its
    // candidate bar are docked at the bottom of the screen rather than at the
    // input's rect, so keeping the hidden sink at the top-left of the terminal
    // avoids spurious keyboard-avoidance panning while the viewport resizes.
    let desktop = is_desktop();
    let place = {
        let term = term.clone();
        computed(move || {
            if !desktop {
                return point(Points::ZERO, Points::ZERO);
            }
            term.rev.get();
            let emu = term.emu.borrow();
            let at = emu.cursor_position();
            let frame = term.rows_frame.get();
            let lh = lh.get();
            let first_screen = emu
                .line_count()
                .saturating_sub(term.screen_size(emu.as_ref()).rows as usize);
            let displayed = displayed_line_count(emu.as_ref(), term.viewport_rows.get());
            let scroll_offset = (lh * displayed as f32 - frame.size.height).max(Points(0.0));
            let cursor_y = lh * (first_screen + at.row as usize) as f32 - scroll_offset;
            let max_x = frame.origin.x + (frame.size.width - Points(1.0)).max(Points(0.0));
            let max_y = frame.origin.y + (frame.size.height - lh).max(Points(0.0));
            point(
                (frame.origin.x + cell_width.get() * at.col as f32).clamp(frame.origin.x, max_x),
                (frame.origin.y + cursor_y).clamp(frame.origin.y, max_y),
            )
        })
    };
    let layout = term.clone();
    let unmount = term.clone();
    cleanup(move || {
        unmount.pending_focus.set(false);
        unmount.sink_ready.set(false);
    });
    let value = term.sink_value;
    input()
        .on_layout(move |b: &Bounds<Points>| {
            layout
                .sink_ready
                .set(b.size.width.0 > 0.0 && b.size.height.0 > 0.0);
            layout.focus_if_ready();
        })
        .element_ref(&term.sink)
        .absolute()
        .left(move || Length::from(place.get().x))
        .top(move || Length::from(place.get().y))
        .w(px(1.0))
        .h(move || {
            if desktop {
                Length::from(lh.get())
            } else {
                Length::from(px(1.0))
            }
        })
        .pointer_events(PointerEvents::None)
        .p_0()
        .border(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(AdaptiveColor::TRANSPARENT)
        // Not 0, which takes the input out of accessibility. A terminal
        // has no translucency and leaves a nearly transparent view out of
        // its geometry and focus: there the sink stays visible (its
        // transparent text draws nothing), as the editor's does.
        .opacity(if crate::terminal::is_terminal() {
            1.0
        } else {
            0.02
        })
        .caret(false)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .paste_behavior(PasteBehavior::Report)
        // A software keyboard's return (Android's editor action, iOS's
        // return key) submits the input rather than pressing Enter: it is
        // the program's Enter, and the keyboard stays. A hardware Enter is
        // the key binding's, which takes it before the input submits.
        .submit_behavior(SubmitBehavior::Submit)
        .value(move || value.get())
        .label(move || props.accessibility_label.get().unwrap_or_default())
        .on_change(move |text: &str| {
            change.sink_changed(text, props.send_composing.get_untracked())
        })
        .on_composition_change(move |c: &Composition| {
            compose.sink_composed(c, props.send_composing.get_untracked())
        })
        .on_paste(move |p: &PasteEvent| paste.paste(&p.text))
        .on(EventKind::KeyPress, move |p: &EventPayload| {
            key.sink_key_event(p)
        })
        .on_submit(move |_: &str| {
            submit.send_input("\r");
            submit.clear_input();
        })
        .on_focus(move || focus.focused.set(true))
        .on_blur(move || blur.focused.set(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red() -> TerminalStyle {
        TerminalStyle {
            fg: Some(TerminalColor::Indexed(1)),
            ..TerminalStyle::default()
        }
    }

    fn texts(segments: &[Segment]) -> Vec<(f32, f32, String)> {
        segments
            .iter()
            .map(|s| {
                (
                    s.x,
                    s.spacing,
                    s.runs.iter().map(|r| r.text.as_str()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_line_is_placed_by_cell_its_narrow_text_together_and_wide_characters_spaced_to_two_cells() {
        let plain = TerminalStyle::default();
        let line = TerminalLine::new(vec![
            TerminalRun::new("ab", plain),
            TerminalRun::new("c", red()),
            TerminalRun::new("中文d|", plain),
        ]);
        // Cells 8 wide; the font draws a CJK character 13 wide.
        let segments = segments(&line, 8.0, |_| 13.0);
        assert_eq!(
            texts(&segments),
            [
                (0.0, 0.0, "abc".into()),
                // Columns 3 to 6: three more a character, half of it before.
                (24.0 + 1.5, 3.0, "中文".into()),
                (56.0, 0.0, "d|".into()),
            ]
        );
        assert_eq!(segments[0].runs.len(), 2, "its styles stay runs");
    }

    #[test]
    fn wide_characters_of_another_advance_or_after_a_joiner_start_a_segment() {
        let plain = TerminalStyle::default();
        let line = TerminalLine::new(vec![TerminalRun::new(
            "中\u{1F44D}\u{1F468}\u{200D}\u{1F469}",
            plain,
        )]);
        let advance = |g: &str| if g == "中" { 13.0 } else { 15.0 };
        let at: Vec<f32> = segments(&line, 8.0, advance).iter().map(|s| s.x).collect();
        // 中 at 0; the thumb (another advance) at 2, the man and his joiner
        // with it; the woman, after the joiner, at 6.
        assert_eq!(at, [1.5, 16.5, 48.5]);
    }

    #[test]
    fn narrow_characters_the_font_draws_off_the_cell_keep_their_cells() {
        let plain = TerminalStyle::default();
        // A logo of block elements from a fallback font, then text: as a
        // terminal draws Claude Code's banner.
        let line = TerminalLine::new(vec![
            TerminalRun::new(" \u{2590}\u{259B}\u{2588}", red()),
            TerminalRun::new("  Code \u{00B7} \u{2500}x", plain),
        ]);
        // Cells 8 wide; the fallback draws the blocks 9.5 wide, the middle
        // dot and the rule a cell wide.
        let advance = |g: &str| match g {
            "\u{2590}" | "\u{259B}" | "\u{2588}" => 9.5,
            _ => 8.0,
        };
        assert_eq!(
            texts(&segments(&line, 8.0, advance)),
            [
                (0.0, 0.0, " ".into()),
                // Columns 1 to 3, each block 1.5 narrower spaced, half of
                // it before.
                (8.0 - 0.75, -1.5, "\u{2590}\u{259B}\u{2588}".into()),
                // The text after them starts at its column, 4.
                (32.0, 0.0, "  Code \u{00B7} \u{2500}x".into()),
            ]
        );
    }

    #[test]
    fn an_empty_line_has_no_segments() {
        assert!(segments(&TerminalLine::default(), 8.0, |_| 13.0).is_empty());
    }

    /// An event of the hidden input.
    #[derive(Clone, Copy)]
    enum Ev<'a> {
        /// `onChange` with the input's whole text.
        Change(&'a str),
        /// `onCompositionChange`: whether a composition is active.
        Compose(bool),
    }
    use Ev::{Change, Compose};

    /// What the terminal sends for `events`, in order.
    fn sent(events: &[Ev]) -> Vec<String> {
        sent_with(SinkText::default(), events)
    }

    /// [`sent`] with `send_composing`.
    fn sent_live(events: &[Ev]) -> Vec<String> {
        sent_with(
            SinkText {
                live: true,
                ..SinkText::default()
            },
            events,
        )
    }

    fn sent_with(mut sink: SinkText, events: &[Ev]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e {
                Change(text) => sink.changed(text),
                Compose(composing) => sink.composed(*composing),
            })
            .filter(|s| !s.is_empty())
            .collect()
    }

    #[test]
    fn typing_sends_each_new_character() {
        assert_eq!(
            sent(&[Change("l"), Change("ls"), Change("ls ")]),
            ["l", "s", " "]
        );
        // The input emptied, then typed into again.
        assert_eq!(sent(&[Change("ab"), Change("c")]), ["ab", "c"]);
        // A software keyboard's Delete edits the text natively: a
        // backspace for each character it took off.
        assert_eq!(
            sent(&[Change("ab"), Change("a"), Change("ac"), Change("")]),
            ["ab", "\u{7f}", "c", "\u{7f}\u{7f}"]
        );
    }

    #[test]
    fn the_inputs_emptying_after_a_line_sends_nothing() {
        let mut sink = SinkText::default();
        assert_eq!(sink.changed("ls"), "ls");
        assert!(sink.mark_cleared());
        // Calling clear_input twice in a row is a clean no-op.
        assert!(!sink.mark_cleared());
        // Platform dropped the stale clear because user typed before it landed:
        // the native text still extends `"ls"`.
        assert_eq!(sink.changed("lsa"), "a");
        // Deleting afterwards reaches the program again.
        assert_eq!(sink.changed("ls"), "\u{7f}");
        assert!(sink.mark_cleared());
        // Platform accepted the clear and emptied the field; typing fresh text
        // (even matching the previous line or a prefix of it) sends it verbatim.
        assert_eq!(sink.changed(""), "");
        assert_eq!(sink.changed(":"), ":");
        assert_eq!(sink.changed(":w"), "w");
        assert_eq!(sink.changed(":wq"), "q");
    }

    #[test]
    fn rapid_typing_after_clear_never_drops_or_reorders_characters() {
        // Case A: clear landed before user started typing `:wq` (or repeating `ls`).
        let mut sink = SinkText::default();
        assert_eq!(sink.changed("ls"), "ls");
        assert!(sink.mark_cleared());
        assert_eq!(sink.changed("l"), "l");
        assert_eq!(sink.changed("ls"), "s");

        // Exact same single character repeated after clear.
        let mut sink = SinkText::default();
        assert_eq!(sink.changed("w"), "w");
        assert!(sink.mark_cleared());
        assert_eq!(sink.changed("w"), "w");
        assert_eq!(sink.changed("wq"), "q");

        // Case B: user typed `:`, `w`, `q` before clear reached the platform
        // (platform drops stale InputValue; text extends `"foo"`).
        let mut sink = SinkText::default();
        assert_eq!(sink.changed("foo"), "foo");
        assert!(sink.mark_cleared());
        assert_eq!(sink.changed("foo:"), ":");
        assert_eq!(sink.changed("foo:w"), "w");
        assert_eq!(sink.changed("foo:wq"), "q");

        // Case C: software Backspace arrives while clear is still in-flight
        // (platform announces ranged deletion on `"foo"` -> `"fo"`).
        let mut sink = SinkText::default();
        assert_eq!(sink.changed("foo"), "foo");
        assert!(sink.mark_cleared());
        sink.ranged_delete = true;
        assert_eq!(sink.changed("fo"), "\u{7f}");
        assert_eq!(sink.changed("fow"), "w");
        assert_eq!(sink.changed("fowq"), "q");
    }

    #[test]
    fn a_composition_in_the_inputs_text_sends_only_its_commit() {
        // iOS, Android and the web: the composed text is in the input's
        // text, reported after the composition's start or change; the
        // commit's change before its end.
        let commit = [
            Change("$"),
            Compose(true),
            Change("$n"),
            Compose(true),
            Change("$ni"),
            Change("$你"),
            Compose(false),
        ];
        assert_eq!(sent(&commit), ["$", "你"]);
        // Typing goes on after it.
        let mut more = commit.to_vec();
        more.push(Change("$你a"));
        assert_eq!(sent(&more), ["$", "你", "a"]);
    }

    #[test]
    fn a_commit_of_the_composed_text_unchanged_is_sent_at_the_end() {
        // The text holds what was composed already: the end commits it,
        // whether the platform reports the text again or not.
        let again = [Compose(true), Change("ni"), Change("ni"), Compose(false)];
        assert_eq!(sent(&again), ["ni"]);
        let silent = [Compose(true), Change("ni"), Compose(false)];
        assert_eq!(sent(&silent), ["ni"]);
    }

    #[test]
    fn a_cancelled_composition_sends_nothing() {
        // In the input's text: the change drops it before the end.
        let removed = [
            Change("a"),
            Compose(true),
            Change("ani"),
            Change("a"),
            Compose(false),
        ];
        assert_eq!(sent(&removed), ["a"]);
        // Outside it (Windows, GPUI, GTK): no change at all.
        assert_eq!(sent(&[Change("a"), Compose(true), Compose(false)]), ["a"]);
    }

    #[test]
    fn a_composition_outside_the_inputs_text_sends_its_commit_once() {
        // Windows, GPUI, AppKit's marking and GTK: no change while it
        // composes, the committed text's change before the end.
        let events = [
            Change("a"),
            Compose(true),
            Compose(true),
            Change("a你"),
            Compose(false),
        ];
        assert_eq!(sent(&events), ["a", "你"]);
        // GTK commits a part while it composes the rest (outside the
        // text): sent with the rest, at the end.
        let partial = [Compose(true), Change("你"), Compose(true), Change("你好")];
        assert!(sent(&partial).is_empty());
        let mut ended = partial.to_vec();
        ended.push(Compose(false));
        assert_eq!(sent(&ended), ["你好"]);
    }

    #[test]
    fn a_part_committed_while_the_rest_composes_in_the_text_is_sent_at_the_end() {
        // Android or iOS: 日本 committed, ご composed after it. Nothing
        // tells the committed part from the composed one, so all of it
        // waits for the end.
        let events = [
            Compose(true),
            Change("にほんご"),
            Compose(true),
            Change("日本ご"),
            Change("日本語"),
        ];
        assert!(sent(&events).is_empty());
        let mut ended = events.to_vec();
        ended.push(Compose(false));
        assert_eq!(sent(&ended), ["日本語"]);
    }

    #[test]
    fn a_cancel_that_removes_text_matching_what_was_sent_sends_nothing() {
        // The composed `c` repeats the end of what was sent; the cancel
        // removes it from the text again.
        let events = [
            Change("abc"),
            Compose(true),
            Change("abcc"),
            Change("abc"),
            Compose(false),
        ];
        assert_eq!(sent(&events), ["abc"]);
    }

    #[test]
    fn nothing_is_sent_while_an_empty_composition_lasts() {
        // A composition that shows no text yet still holds back the
        // changes reported during it.
        let events = [Change("a"), Compose(true), Change("ax")];
        assert_eq!(sent(&events), ["a"]);
        let mut cancelled = events.to_vec();
        cancelled.extend([Change("a"), Compose(false)]);
        assert_eq!(sent(&cancelled), ["a"]);
        let mut committed = events.to_vec();
        committed.push(Compose(false));
        assert_eq!(sent(&committed), ["a", "x"]);
    }

    #[test]
    fn a_composition_ended_before_its_commit_is_reported_sends_the_commit_once() {
        // The headless driver's typing after a composition: its end with
        // nothing committed, then the typed text.
        let events = [Change("a"), Compose(true), Compose(false), Change("a你")];
        assert_eq!(sent(&events), ["a", "你"]);
    }

    #[test]
    fn live_a_composed_word_is_sent_letter_by_letter() {
        // A phone's keyboard composing a word, then its space.
        let events = [
            Change("$ "),
            Compose(true),
            Change("$ l"),
            Change("$ ls"),
            Compose(false),
            Change("$ ls "),
        ];
        assert_eq!(sent_live(&events), ["$ ", "l", "s", " "]);
        // The same without it: the word at its end.
        assert_eq!(sent(&events), ["$ ", "ls", " "]);
    }

    #[test]
    fn live_a_rewritten_word_is_erased_and_sent_again() {
        // Autocorrect or a suggestion replaces letters sent already.
        let events = [
            Compose(true),
            Change("helo"),
            Change("hello"),
            Change("help"),
            Compose(false),
        ];
        assert_eq!(sent_live(&events), ["helo", "\u{7f}lo", "\u{7f}\u{7f}p"]);
        // Letters an input method composes into a character.
        let kana = [Compose(true), Change("ni"), Change("你"), Compose(false)];
        assert_eq!(sent_live(&kana), ["ni", "\u{7f}\u{7f}你"]);
    }

    #[test]
    fn live_a_cancelled_composition_erases_what_it_sent() {
        let events = [
            Change("a"),
            Compose(true),
            Change("abc"),
            Change("a"),
            Compose(false),
            Change("ad"),
        ];
        assert_eq!(sent_live(&events), ["a", "bc", "\u{7f}\u{7f}", "d"]);
    }

    #[test]
    fn live_a_rewrite_never_erases_what_was_sent_before_the_composition() {
        // A suggestion for the whole input, earlier lines included: only
        // the composed word is erased; what came before stays.
        let events = [
            Change("pwdls"),
            Compose(true),
            Change("pwdlsgi"),
            Change("how'd i"),
            Compose(false),
        ];
        assert_eq!(sent_live(&events), ["pwdls", "gi", "\u{7f}\u{7f} i"]);
    }

    #[test]
    fn live_a_composition_outside_the_inputs_text_still_sends_its_commit_once() {
        // Windows, GPUI and GTK report no change while composing: the
        // commit, as without it.
        let events = [
            Change("a"),
            Compose(true),
            Compose(true),
            Change("a你"),
            Compose(false),
        ];
        assert_eq!(sent_live(&events), ["a", "你"]);
    }

    #[test]
    fn palette() {
        assert_eq!(indexed(1, &ANSI_DARK), 0xcd3131);
        assert_eq!(indexed(3, &ANSI_LIGHT), 0x949800);
        assert_eq!(indexed(16, &ANSI_DARK), 0);
        assert_eq!(indexed(231, &ANSI_LIGHT), 0xffffff);
        assert_eq!(indexed(232, &ANSI_DARK), 0x080808);
    }

    fn hex(hex: u32) -> Hsla {
        nsh_core::color::rgb(hex).into()
    }

    #[test]
    fn text_keeps_its_contrast_with_its_cell() {
        let (paper, ink) = (hex(0xfaf9f6), hex(0x141413));
        // PowerShell's commands (bright yellow) and its predictions (bright
        // white) on a light background, black on a dark one.
        let light = [
            color(TerminalColor::Indexed(11), &ANSI_LIGHT),
            hex(0xffffff),
        ];
        for fg in light {
            let drawn = readable(fg, paper);
            assert!(drawn.contrast_ratio(paper) >= LEAST_CONTRAST - 0.01);
            assert!(drawn.l < fg.l, "darker on paper");
        }
        let drawn = readable(hex(0x000000), ink);
        assert!(drawn.contrast_ratio(ink) >= LEAST_CONTRAST - 0.01);
        // What reads already stays as it is.
        let red = color(TerminalColor::Indexed(1), &ANSI_LIGHT);
        assert_eq!(readable(red, paper), red);
        assert_eq!(readable(hex(0xe5e5e5), ink), hex(0xe5e5e5));
    }

    #[test]
    fn block_graphic_runs_preserve_true_rgb_colors_without_contrast_crushing() {
        assert!(is_graphic_run("▀▄█"));
        assert!(is_graphic_run(" ▄▀▀▄ "));
        assert!(!is_graphic_run(""));
        assert!(!is_graphic_run("   "));
        assert!(!is_graphic_run("Antigravity CLI"));
        assert!(!is_graphic_run("▀ A"));

        // Bright orange fg over red-orange bg (like the Antigravity CLI rainbow A logo):
        // enforcing contrast would crush fg near black, whereas graphic runs keep exact RGB.
        let style = TerminalStyle {
            fg: Some(TerminalColor::Rgb(255, 160, 0)),
            bg: Some(TerminalColor::Rgb(255, 80, 0)),
            ..TerminalStyle::default()
        };
        let default_fg = AdaptiveColor {
            light: hex(0x141413),
            dark: hex(0xfaf9f6),
        };
        let default_bg = AdaptiveColor {
            light: hex(0xfaf9f6),
            dark: hex(0x141413),
        };
        let (crushed_fg, _) = colors_for_theme(style, default_fg, default_bg, true);
        let (exact_fg, exact_bg) = colors_for_theme(style, default_fg, default_bg, false);
        let expected_fg = color(TerminalColor::Rgb(255, 160, 0), &ANSI_LIGHT);
        let expected_bg = color(TerminalColor::Rgb(255, 80, 0), &ANSI_LIGHT);
        assert_eq!(exact_fg.unwrap().light, expected_fg);
        assert_eq!(exact_bg.unwrap().light, expected_bg);
        assert_ne!(crushed_fg.unwrap().light, expected_fg);
    }

    #[test]
    fn suffix_replacement_erases_replaced_tail_before_sending_new_text() {
        // An in-place suffix replacement (e.g. keyboard autocorrect rewriting "/model" to "/mod le")
        // erases the replaced tail instead of appending " le" after "/model".
        assert_eq!(
            sent(&[Change("/model"), Change("/mod le")]),
            ["/model", "\u{7f}\u{7f} le"]
        );
        // A full platform reset (`shared == 0`) still sends only the new text.
        assert_eq!(sent(&[Change("ab"), Change("c")]), ["ab", "c"]);
    }

    #[test]
    fn displayed_line_count_trims_trailing_blanks_on_taller_remote_screens() {
        // Fresh 80x50 shell with 3 lines viewed in a 24-row viewport: trims rows 3..50.
        let mut emu = VtEmulator::new(TerminalSize::new(80, 50), 100);
        emu.feed(b"Last login\r\n~\r\nprompt> ");
        assert_eq!(displayed_line_count(&emu, 24), 3);
        // Unlaid-out viewport or viewport >= screen_rows keeps full count.
        assert_eq!(displayed_line_count(&emu, 0), 50);
        assert_eq!(displayed_line_count(&emu, 50), 50);
        assert_eq!(displayed_line_count(&emu, 60), 50);

        // Output exceeding viewport rows trims only trailing blank rows beyond active content.
        let mut mid = VtEmulator::new(TerminalSize::new(80, 50), 100);
        for i in 0..35 {
            mid.feed(format!("line-{i}\r\n").as_bytes());
        }
        mid.feed(b"bottom> ");
        assert_eq!(displayed_line_count(&mid, 24), 36);

        // Scrollback + `clear` keeps one viewport of active-screen rows so `clear` stays clean
        // without pushing row 0 off the top of the viewport.
        let mut cleared = VtEmulator::new(TerminalSize::new(80, 50), 100);
        for i in 0..80 {
            cleared.feed(format!("hist-{i}\r\n").as_bytes());
        }
        cleared.feed(b"\x1b[2J\x1b[Hfresh> ");
        let first_screen = cleared.line_count() - 50;
        assert!(first_screen > 0);
        assert_eq!(displayed_line_count(&cleared, 24), first_screen + 24);

        // Non-empty content below the cursor (e.g. a bottom status bar) is preserved.
        let mut status = VtEmulator::new(TerminalSize::new(80, 50), 100);
        status.feed(b"top> \x1b[50;1HSTATUS\x1b[1;6H");
        assert_eq!(displayed_line_count(&status, 24), 50);

        // Alternate screen always preserves the full grid.
        let mut alt = VtEmulator::new(TerminalSize::new(80, 50), 100);
        alt.feed(b"\x1b[?1049hvim");
        assert_eq!(displayed_line_count(&alt, 24), 50);
    }
}
