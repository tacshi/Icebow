//! What a page in a browser has of the link: the one host it came from, kept in the browser's storage
//! (`kept`), and the same answer to all that only a program of its own can do (`absent`). The page's
//! WebSocket is opened by the client, as a browser never blocks to read one.

mod absent;
mod kept;

pub use self::{absent::*, kept::*};
