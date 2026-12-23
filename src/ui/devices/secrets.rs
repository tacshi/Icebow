//! Keeps secrets out of screenshots, recordings and screen sharing: while one is on screen, the
//! window is left out of them (macOS and Windows).

use nsh_core::{desktop::WindowAttributes, prelude::*};

/// How many secrets the window shows now.
#[derive(Clone, Copy)]
pub(crate) struct Secrets(Signal<usize>);

impl Secrets {
    pub(crate) fn new() -> Self {
        Self(signal(0))
    }

    /// The window's capture attribute, to give it reactively.
    pub(crate) fn window(self) -> WindowAttributes {
        let mut window = WindowAttributes::default();
        window.capture = Some(self.0.get() == 0);
        window
    }
}

/// For a view that shows a secret to call: until it is disposed, its window stays out of captures.
pub(crate) fn shows_secret() {
    if let Some(Secrets(shown)) = use_context::<Secrets>() {
        untracked(|| shown.update(|shown| *shown += 1));
        cleanup(move || untracked(|| shown.update(|shown| *shown -= 1)));
    }
}
