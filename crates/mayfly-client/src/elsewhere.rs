//! On a platform with no local socket yet, a device has no host to reach on its own machine.

use std::path::PathBuf;

use mayfly_proto::Call;

use crate::link::{Link, Update};

/// Which host a device keeps a connection to, and how it reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Here(PathBuf),
    Linked { home: PathBuf, code: Option<String>, name: String },
}

/// A device's connection to one host. Here it never connects.
pub struct Client;

impl Client {
    pub fn connect(_host: Host, mut hear: impl FnMut(Update) + Send + 'static) -> Self {
        hear(Update::Link(Link::Lost("This build of Mayfly cannot reach a host on this computer yet.".into())));
        Self
    }

    pub fn pair(&self, _code: &str) {}

    pub fn ask(&self, _call: Call) -> bool {
        false
    }
}
