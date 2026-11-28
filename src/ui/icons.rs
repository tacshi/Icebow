//! Icons: Lucide outlines at one stroke weight (DESIGN.md, "Icons").

use nsh_core::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Terminal,
    /// Stop a Work.
    Stop,
    /// A plain folder.
    Folder,
    /// A repository.
    Branch,
    File,
    /// The files a Work changed.
    Changes,
    Check,
    ChevronDown,
    /// Send what is in the Line.
    Send,
    /// Talk to the Line.
    Talk,
    /// The arc of a spinner.
    Arc,
    /// Something new: a Work, a folder.
    Plus,
    /// Take something away.
    Close,
    ChevronRight,
    /// Back from a result to the Works.
    Back,
    /// Out of Mayfly, to another app.
    External,
    /// Another device: a phone.
    Phone,
    /// The list beside the open Work: show it or fold it away.
    Sidebar,
    /// Read a code with the camera.
    Scan,
}

impl Icon {
    fn body(self) -> &'static str {
        match self {
            Icon::Terminal => r#"<polyline points="4 17 10 11 4 5"/><line x1="12" x2="20" y1="19" y2="19"/>"#,
            Icon::Stop => r#"<rect width="14" height="14" x="5" y="5" rx="2"/>"#,
            Icon::Folder => {
                r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
            }
            Icon::Branch => {
                r#"<line x1="6" x2="6" y1="3" y2="15"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M18 9a9 9 0 0 1-9 9"/>"#
            }
            Icon::File => {
                r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/>"#
            }
            Icon::Changes => r#"<path d="M12 3v14"/><path d="M5 10h14"/><path d="M5 21h14"/>"#,
            Icon::Check => r#"<path d="M20 6 9 17l-5-5"/>"#,
            Icon::ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
            Icon::Send => r#"<path d="m5 12 7-7 7 7"/><path d="M12 19V5"/>"#,
            Icon::Talk => {
                r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/>"#
            }
            Icon::Arc => r#"<path d="M21 12a9 9 0 1 1-6.219-8.56"/>"#,
            Icon::Plus => r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#,
            Icon::Close => r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#,
            Icon::ChevronRight => r#"<path d="m9 18 6-6-6-6"/>"#,
            Icon::Back => r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#,
            Icon::Phone => r#"<rect width="14" height="20" x="5" y="2" rx="2" ry="2"/><path d="M12 18h.01"/>"#,
            Icon::Scan => {
                r#"<path d="M3 7V5a2 2 0 0 1 2-2h2"/><path d="M17 3h2a2 2 0 0 1 2 2v2"/><path d="M21 17v2a2 2 0 0 1-2 2h-2"/><path d="M7 21H5a2 2 0 0 1-2-2v-2"/><rect width="5" height="5" x="7" y="7" rx="1"/><path d="M17 12v4a1 1 0 0 1-1 1h-4"/><path d="M17 8V7"/><path d="M7 17h.01"/>"#
            }
            Icon::External => {
                r#"<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>"#
            }
            Icon::Sidebar => r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/>"#,
        }
    }

    fn source(self) -> String {
        data_url(&format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
            self.body()
        ))
    }
}

/// SVG markup as a `data:` URL an `svg` element can show.
pub(super) fn data_url(markup: &str) -> String {
    let mut url = String::from("data:image/svg+xml,");
    for byte in markup.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// `icon` at `size` points, in the text color of where it sits.
pub fn icon(icon: Icon, size: f32) -> Svg {
    svg(icon.source()).size(px(size)).flex_shrink_0()
}

/// An icon that follows a signal, as the Line's send and talk do.
pub fn icon_of(icon: impl Fn() -> Icon + 'static, size: f32) -> Svg {
    svg(move || icon().source()).size(px(size)).flex_shrink_0()
}
