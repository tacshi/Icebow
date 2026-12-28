//! The app's own files, by their paths, wherever it runs: what the person chose in it, and what they
//! handed it, as pictures they pasted.

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod disk;

#[cfg(target_arch = "wasm32")]
pub use browser::{about, choose, download, forget, handed_over, keep, read};
#[cfg(not(target_arch = "wasm32"))]
pub use disk::{about, choose, download, forget, handed_over, keep, read};

/// How long a file is of use. A browser holds only little for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lasts {
    /// Until it is forgotten. What is in it is text.
    ForGood,
    /// While the app is open at least.
    ForNow,
}

/// What a message being written shows of a file along with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub folder: bool,
    pub bytes: u64,
    /// Where the app shows it from, if it is a picture.
    pub shown: String,
}
