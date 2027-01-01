//! The results a host serves, and the files it takes, by their addresses.

#[cfg(not(target_arch = "wasm32"))]
mod saved;
#[cfg(target_arch = "wasm32")]
mod unsaved;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use saved::hand;
#[cfg(not(target_arch = "wasm32"))]
pub use saved::{fetch_bytes, save};
#[cfg(target_arch = "wasm32")]
pub(crate) use unsaved::hand;
#[cfg(target_arch = "wasm32")]
pub use unsaved::{fetch_bytes, save};

fn escaped(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for byte in name.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => escaped.push(byte as char),
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}

pub fn asked_by(file: &icebow_proto::HandedFile) -> String {
    if file.at.is_empty() { file.name.clone() } else { format!("{}/{}", file.at, file.name) }
}

pub fn address(from: &str, file: &icebow_proto::HandedFile) -> String {
    format!("{from}{}", escaped(&asked_by(file)))
}

/// Whether `from` is where a host's results reach this device: a port of its own.
#[cfg(not(target_arch = "wasm32"))]
fn serves_results(from: &str) -> bool {
    let at = from.strip_prefix("http://").and_then(|rest| rest.split_once('/')).map(|(at, _)| at);
    at.and_then(|at| at.parse::<std::net::SocketAddr>().ok()).is_some_and(|at| at.ip().is_loopback())
}

/// Whether `from` is where a host's results reach this page: the door it came from.
#[cfg(target_arch = "wasm32")]
fn serves_results(from: &str) -> bool {
    let origin = web_sys::window().and_then(|page| page.location().origin().ok());
    origin.is_some_and(|origin| from.strip_prefix(&origin).is_some_and(|path| path.starts_with("/results/")))
}

/// Builds the URL of a linked/handed file under `from`, preserving `/` segment separators so
/// embedded viewers (such as PDF WebViews) see the real filename and extension.
pub fn file_url(from: &str, name: &str) -> Option<String> {
    if !serves_results(from) || from.bytes().any(|b| b <= b' ' || b == 0x7f) || name.is_empty() {
        return None;
    }
    let encoded: String = name.split('/').map(escaped).collect::<Vec<_>>().join("/");
    Some(format!("{from}{encoded}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_escaped_for_an_address() {
        assert_eq!(escaped("tide tables 2.txt"), "tide%20tables%202.txt");
        assert_eq!(escaped("a/b"), "a%2Fb");
    }

    #[test]
    fn file_url_preserves_path_segments_and_requires_loopback() {
        assert_eq!(
            file_url("http://127.0.0.1:43210/get/abcdef/", "linked/0123/Soflover A5.pdf").as_deref(),
            Some("http://127.0.0.1:43210/get/abcdef/linked/0123/Soflover%20A5.pdf")
        );
        assert_eq!(file_url("http://192.168.1.2:43210/get/abcdef/", "linked/0123/a.pdf"), None);
        assert_eq!(file_url("https://127.0.0.1:43210/get/abcdef/", "linked/0123/a.pdf"), None);
        assert_eq!(file_url("http://127.0.0.1:43210/get/abcdef/", ""), None);
    }
}
