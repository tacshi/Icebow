//! The emulators under the app's terminals, by where a terminal's program runs.
//!
//! A terminal element feeds its emulator, resizes it to the view and sends the program its replies.
//! That suits a shell of this app ([`provide_for_local_shell`]). A host answers its shells itself,
//! once, whichever devices show them ([`provide_for_host_shells`]). A Rex server does too, and owns
//! the grid as well, which clients of other sizes share ([`RemoteTerminal`]).

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
mod ghostty;

use std::{cell::RefCell, rc::Rc};

use nsh_base::{
    Terminal, TerminalApi, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalEmulatorFactory,
    TerminalLine, TerminalModes, TerminalSize, VtEmulator,
};
use nsh_core::prelude::*;

/// An emulator that may take the state of another from a snapshot.
trait Restore: TerminalEmulator {
    /// Takes the state in `snapshot` (Ghostty's `GHOSTSNP`): how many bytes it was, so that those
    /// after it can be fed as output, `None` when it goes on past these, or an error when this
    /// emulator reads none or it is no snapshot.
    fn restore(&mut self, _snapshot: &[u8]) -> Result<Option<usize>, ()> {
        Err(())
    }
}

impl Restore for VtEmulator {}

fn emulator(size: TerminalSize, scrollback: usize) -> Box<dyn Restore> {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
    if let Some(ghostty) = ghostty::Ghostty::new(size, scrollback) {
        return Box::new(ghostty);
    }
    Box::new(VtEmulator::new(size, scrollback))
}

/// What the mouse did, as a terminal tells a program that tracks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mouse {
    /// A button went down or came up: the person uses this terminal.
    Button,
    /// It moved, or its wheel turned. A program may ask for every move, so this says nothing of
    /// whether the person uses this terminal.
    Passing,
}

/// What `data`, which a terminal sends its program, tells of the mouse: `ESC [ < button ; column ;
/// row`, then `M` or `m`. `None` for what the person typed or pasted.
pub(crate) fn mouse(data: &str) -> Option<Mouse> {
    const MOVED: u32 = 32;
    const WHEEL: u32 = 64;
    let mut numbers = data.strip_prefix("\x1b[<")?.strip_suffix(['M', 'm'])?.split(';').map(str::parse::<u32>);
    let (Some(Ok(button)), Some(Ok(_)), Some(Ok(_)), None) =
        (numbers.next(), numbers.next(), numbers.next(), numbers.next())
    else {
        return None;
    };
    Some(if button & (MOVED | WHEEL) == 0 { Mouse::Button } else { Mouse::Passing })
}

/// The terminals below show shells of a host, which answers what they ask of their terminal.
pub(crate) fn provide_for_host_shells() {
    provide_host_shells(true);
}

/// The terminals below show a shell of a host that its agent alone types in. Its program hears no
/// mouse, which selects and scrolls there whatever the program tracks.
pub(crate) fn provide_for_agent_shell() {
    provide_host_shells(false);
}

fn provide_host_shells(hears_mouse: bool) {
    provide_context(TerminalEmulatorFactory::new(move |size, scrollback| {
        let emulator = Rc::new(RefCell::new(emulator(size, scrollback)));
        Box::new(Elsewhere { emulator, own_grid: false, hears_mouse })
    }));
}

/// The terminals below show a shell this app runs, which only they can answer.
pub(crate) fn provide_for_local_shell() {
    provide_context(TerminalEmulatorFactory::new(|size, scrollback| emulator(size, scrollback)));
}

/// A terminal of a program on a server that answers it and sets its grid, whatever size the view is.
#[derive(Clone)]
pub(crate) struct RemoteTerminal {
    view: ComponentRef<Terminal>,
    emulator: Rc<RefCell<Option<Shared>>>,
}

type Shared = Rc<RefCell<Box<dyn Restore>>>;

impl RemoteTerminal {
    /// The terminal `view` is the ref of, once it is made where this is provided.
    pub(crate) fn new(view: ComponentRef<Terminal>) -> Self {
        Self { view, emulator: Rc::default() }
    }

    /// The terminal made below is this one.
    pub(crate) fn provide(&self) {
        let made = self.emulator.clone();
        provide_context(TerminalEmulatorFactory::new(move |size, scrollback| {
            let emulator = Rc::new(RefCell::new(emulator(size, scrollback)));
            made.replace(Some(emulator.clone()));
            Box::new(Elsewhere { emulator, own_grid: true, hears_mouse: true })
        }));
    }

    /// Its screen, while it is mounted.
    pub(crate) fn screen(&self) -> Option<RemoteScreen> {
        Some(RemoteScreen { view: self.view.api::<TerminalApi>()?, emulator: self.emulator.borrow().clone()? })
    }
}

/// The screen of a mounted [`RemoteTerminal`], as its server has it.
pub(crate) struct RemoteScreen {
    view: Rc<TerminalApi>,
    emulator: Shared,
}

impl RemoteScreen {
    pub(crate) fn write(&self, output: &[u8]) {
        self.view.write_bytes(output);
    }

    pub(crate) fn reset(&self) {
        self.view.reset();
    }

    pub(crate) fn text(&self) -> String {
        self.view.text()
    }

    /// Reads only the last `max_lines` lines from the emulator without allocating and joining the
    /// full scrollback buffer (e.g. 5,050 lines) on every Rex output chunk.
    pub(crate) fn tail_text(&self, max_lines: usize) -> String {
        let emu = self.emulator.borrow();
        let total = emu.line_count();
        let start = total.saturating_sub(max_lines);
        let mut out = String::new();
        for idx in start..total {
            if idx > start {
                out.push('\n');
            }
            out.push_str(emu.line(idx).text().trim_end());
        }
        out
    }

    /// The server's grid: columns and rows.
    pub(crate) fn grid(&self) -> (u16, u16) {
        let size = self.emulator.borrow().screen_size().unwrap_or_default();
        (size.cols, size.rows)
    }

    pub(crate) fn set_grid(&self, cols: u16, rows: u16) {
        if self.grid() == (cols, rows) {
            return;
        }
        self.emulator.borrow_mut().resize(TerminalSize::new(cols, rows));
        self.redraw();
    }

    /// Shows the screen in `snapshot`, its cursor in view, and takes its grid: see [`Restore::restore`].
    pub(crate) fn restore(&self, snapshot: &[u8]) -> Result<Option<usize>, ()> {
        let restored = self.emulator.borrow_mut().restore(snapshot);
        if matches!(restored, Ok(Some(_))) {
            self.redraw();
            self.view.scroll_to_cursor();
        }
        restored
    }

    /// The view reads its emulator again after output only, so it gets some that says nothing.
    fn redraw(&self) {
        self.view.write_bytes(b"");
    }
}

/// The emulator of a program that something else answers: its own replies go nowhere.
struct Elsewhere {
    emulator: Shared,
    /// The program's grid is not the view's, which then only shows it.
    own_grid: bool,
    /// The program is told of the mouse if it tracks it.
    hears_mouse: bool,
}

impl TerminalEmulator for Elsewhere {
    fn feed(&mut self, bytes: &[u8]) {
        self.emulator.borrow_mut().feed(bytes);
    }

    fn resize(&mut self, size: TerminalSize) {
        if !self.own_grid {
            self.emulator.borrow_mut().resize(size);
        }
    }

    fn line_count(&self) -> usize {
        self.emulator.borrow().line_count()
    }

    fn line(&self, index: usize) -> TerminalLine {
        self.emulator.borrow().line(index)
    }

    fn screen_size(&self) -> Option<TerminalSize> {
        self.emulator.borrow().screen_size()
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        self.emulator.borrow().cursor()
    }

    fn cursor_position(&self) -> TerminalCursor {
        self.emulator.borrow().cursor_position()
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        let mut events = self.emulator.borrow_mut().take_events();
        events.retain(|event| !matches!(event, TerminalEmulatorEvent::Reply(_)));
        events
    }

    fn modes(&self) -> TerminalModes {
        let mut modes = self.emulator.borrow().modes();
        if !self.hears_mouse {
            modes.mouse_tracking = None;
        }
        modes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elsewhere(own_grid: bool) -> (Shared, Elsewhere) {
        let emulator: Shared = Rc::new(RefCell::new(emulator(TerminalSize::new(20, 4), 100)));
        (emulator.clone(), Elsewhere { emulator, own_grid, hears_mouse: true })
    }

    #[test]
    fn a_button_says_the_person_uses_a_terminal_and_a_move_or_the_wheel_does_not() {
        for (data, told) in [
            ("\x1b[<0;3;4M", Some(Mouse::Button)),
            ("\x1b[<0;3;4m", Some(Mouse::Button)),
            // The right button, with Control held.
            ("\x1b[<18;3;4M", Some(Mouse::Button)),
            ("\x1b[<35;3;4M", Some(Mouse::Passing)),
            ("\x1b[<32;3;4M", Some(Mouse::Passing)),
            ("\x1b[<65;3;4M", Some(Mouse::Passing)),
            // Typed or pasted.
            ("m", None),
            ("\x1b[A", None),
            ("\x1b[<0;3;4M and more", None),
            ("\x1b[<0;3M", None),
        ] {
            assert_eq!(mouse(data), told, "{data:?}");
        }
    }

    #[test]
    fn the_program_of_an_agents_shell_hears_no_mouse() {
        let (_, mut shown) = elsewhere(false);
        shown.feed(b"\x1b[?1003;1006h\x1b[?2004h");
        assert!(shown.modes().mouse_tracking.is_some());
        shown.hears_mouse = false;
        assert!(shown.modes().mouse_tracking.is_none());
        assert!(shown.modes().bracketed_paste);
    }

    #[test]
    fn replies_stay_here_and_the_rest_is_told() {
        let (_, mut shown) = elsewhere(false);
        shown.feed(b"\x1b[6n\x1b]0;build\x07\x07");
        assert_eq!(shown.take_events(), [TerminalEmulatorEvent::Title("build".into()), TerminalEmulatorEvent::Bell]);
    }

    #[test]
    fn only_a_grid_of_its_own_ignores_the_view() {
        let (_, mut host) = elsewhere(false);
        host.resize(TerminalSize::new(50, 10));
        assert_eq!(host.screen_size(), Some(TerminalSize::new(50, 10)));

        let (server, mut remote) = elsewhere(true);
        remote.resize(TerminalSize::new(50, 10));
        assert_eq!(remote.screen_size(), Some(TerminalSize::new(20, 4)));
        server.borrow_mut().resize(TerminalSize::new(120, 35));
        assert_eq!(remote.screen_size(), Some(TerminalSize::new(120, 35)));
    }
}
