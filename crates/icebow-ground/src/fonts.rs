//! The font families installed on the device the app runs on.

/// A font family the text engine can draw with by [`Self::family`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// What a `font-family` list names it by.
    pub family: String,
    /// What the person knows it as, in the system's language: 苹方-简 for PingFang SC.
    pub name: String,
    /// Whether it has Latin letters, digits and signs.
    pub latin: bool,
    /// Whether it has Chinese characters, kana or hangul.
    pub cjk: bool,
}

/// The families installed here, each once, by name. None where the system does not tell, or has
/// none the text engine could draw with. Reads the system's fonts, so call it off the main thread.
pub fn installed() -> Vec<Installed> {
    Vec::new()
}
