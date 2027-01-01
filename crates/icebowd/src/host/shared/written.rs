//! What a change is to the connected clients, in the words that go to them.

use std::sync::{Arc, OnceLock};

use super::Screen;

/// The words of one change. Most clients are told of it in the same ones, which are written once: for
/// each screen, and compressed or not. None is a frame too long to go whole.
#[derive(Default)]
pub(crate) struct Written([OnceLock<Option<Arc<[u8]>>>; 4]);

impl Written {
    /// What goes to a client on `screen`, written by `write` if no other was told like this yet.
    pub(crate) fn or_write(
        &self,
        screen: Screen,
        is_compressed: bool,
        write: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Arc<[u8]>> {
        let way = usize::from(screen == Screen::Own) * 2 + usize::from(is_compressed);
        self.0[way].get_or_init(|| write().map(Arc::from)).clone()
    }
}
