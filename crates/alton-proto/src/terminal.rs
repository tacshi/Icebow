use serde::{Deserialize, Serialize};

use crate::SessionId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub String);

/// Metadata for an Alton-managed dev server running inside a [`Shell`] terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevServer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl DevServer {
    /// Display name for chips, tray rows, and terminal tabs, falling back to `command` or `"Dev server"`.
    pub fn display_name<'a>(&'a self, command: Option<&'a str>) -> &'a str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| command.map(str::trim).filter(|cmd| !cmd.is_empty()))
            .unwrap_or("Dev server")
    }

    /// Loopback URL to open or preview, preferring the explicit `url` or deriving `http://localhost:<port>`.
    pub fn preview_url(&self) -> Option<String> {
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|url| !url.is_empty()) {
            return Some(url.to_owned());
        }
        self.port.filter(|&port| port >= 1024).map(|port| format!("http://localhost:{port}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shell {
    pub id: TerminalId,
    pub title: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u32>,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_server: Option<DevServer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub command: String,
    pub folder: String,
    pub code: u32,
    #[serde(default)]
    pub printed: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stopped: bool,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cells {
    pub cols: u16,
    pub rows: u16,
}

impl Cells {
    pub const LEAST: Cells = Cells { cols: 20, rows: 4 };

    pub fn usable(self) -> bool {
        self.cols >= Self::LEAST.cols && self.rows >= Self::LEAST.rows
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Bytes, Call, Frame};

    #[test]
    fn a_shell_reads_as_the_protocol_document_shows_it() {
        let shell = Shell {
            id: TerminalId("t3".into()),
            title: "zsh".into(),
            folder: "/Users/ada/storefront".into(),
            session: Some(SessionId("w1".into())),
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
        };
        let json = json!({
            "id": "t3", "title": "zsh", "folder": "/Users/ada/storefront", "session": "w1", "cols": 80, "rows": 24
        });
        assert_eq!(serde_json::to_value(&shell).unwrap(), json);
        assert_eq!(serde_json::from_value::<Shell>(json).unwrap(), shell);
    }

    #[test]
    fn output_is_bytes_and_says_when_it_starts_the_screen_again() {
        let frame = Frame::Output { terminal: TerminalId("t3".into()), data: Bytes(b"ls\r\n".to_vec()), fresh: true };
        let json = json!({ "frame": "output", "terminal": "t3", "data": "bHMNCg==", "fresh": true });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
        let more = json!({ "frame": "output", "terminal": "t3", "data": "bHMNCg==" });
        let Frame::Output { fresh, .. } = serde_json::from_value::<Frame>(more).unwrap() else { panic!("output") };
        assert!(!fresh);
    }

    #[test]
    fn what_a_program_copied_is_text() {
        let frame = Frame::Copied { terminal: TerminalId("t3".into()), text: "cargo test".into() };
        let json = json!({ "frame": "copied", "terminal": "t3", "text": "cargo test" });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn a_new_shell_is_asked_for_with_its_size_and_where_it_starts() {
        let call = Call::OpenTerminal {
            session: Some(SessionId("w1".into())),
            projects: Vec::new(),
            size: Cells { cols: 100, rows: 30 },
            tag: Some("p4".into()),
        };
        let frame = Frame::Req { id: 3, call };
        let params = json!({ "session": "w1", "size": { "cols": 100, "rows": 30 }, "tag": "p4" });
        let json = json!({ "frame": "req", "id": 3, "method": "terminals.open", "params": params });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn a_command_is_run_in_a_session_and_its_terminal_names_it() {
        let size = Cells { cols: 100, rows: 30 };
        let call = Call::Run { session: SessionId("w1".into()), command: "make test".into(), size, tag: None };
        let frame = Frame::Req { id: 4, call };
        let params = json!({ "session": "w1", "command": "make test", "size": { "cols": 100, "rows": 30 } });
        let json = json!({ "frame": "req", "id": 4, "method": "terminals.run", "params": params });
        assert_eq!(serde_json::to_value(&frame).unwrap(), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
        let shell = json!({ "id": "t4", "title": "zsh", "folder": "/tmp", "command": "make test", "ended": 2 });
        let shell: Shell = serde_json::from_value(shell).unwrap();
        assert_eq!((shell.command.as_deref(), shell.ended), (Some("make test"), Some(2)));
    }

    #[test]
    fn a_size_too_small_to_type_in_is_not_given_to_a_shell() {
        assert!(Cells { cols: 80, rows: 24 }.usable());
        assert!(!Cells { cols: 1, rows: 1 }.usable());
        assert!(!Cells { cols: 80, rows: 2 }.usable());
    }

    #[test]
    fn a_dev_server_shell_round_trips_and_derives_preview_url() {
        let server = DevServer { name: Some("web".into()), port: Some(5173), url: None };
        assert_eq!(server.display_name(Some("npm run dev")), "web");
        assert_eq!(server.preview_url().as_deref(), Some("http://localhost:5173"));
        let shell = Shell {
            id: TerminalId("t5".into()),
            title: "web".into(),
            folder: "/Users/ada/storefront".into(),
            session: Some(SessionId("w1".into())),
            ended: None,
            cols: 120,
            rows: 36,
            agent: false,
            command: Some("npm run dev".into()),
            dev_server: Some(server),
        };
        let encoded = serde_json::to_value(&shell).unwrap();
        assert_eq!(encoded["dev_server"], json!({ "name": "web", "port": 5173 }));
        assert_eq!(serde_json::from_value::<Shell>(encoded).unwrap(), shell);
    }
}
