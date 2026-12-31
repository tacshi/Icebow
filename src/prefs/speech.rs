//! What the person chose to make out what they dictate, in place of the device's own recognition.

use std::fmt;

/// A recognizer of a plugin, wherever that is installed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RecognizerKey {
    pub plugin: String,
    pub id: String,
}

impl RecognizerKey {
    /// Reads `<plugin>:<recognizer>`.
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        let (plugin, id) = key.trim().split_once(':')?;
        let known = icebow_proto::valid_plugin_id(plugin) && icebow_proto::valid_plugin_tool_name(id);
        known.then(|| Self { plugin: plugin.to_owned(), id: id.to_owned() })
    }
}

impl fmt::Display for RecognizerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.plugin, self.id)
    }
}
