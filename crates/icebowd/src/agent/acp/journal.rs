//! Files in which an agent keeps what its sessions do, a line of JSON for each thing, followed as they
//! grow: some agents keep there what they do not tell of their subagents.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

/// How much of a file is read at a time.
const PART: u64 = 2 * 1024 * 1024;
/// A longer line is skipped.
const MAX_LINE_BYTES: usize = 512 * 1024;

/// The lines added to a file since they were last read.
pub(super) struct Tail {
    path: PathBuf,
    offset: u64,
    pending_line: Vec<u8>,
    /// Whether the line being read is too long.
    skips: bool,
}

impl Tail {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, offset: 0, pending_line: Vec::new(), skips: false }
    }

    pub(super) fn skip_to_end(&mut self) {
        self.offset = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        self.forget_line();
    }

    fn forget_line(&mut self) {
        self.pending_line.clear();
        self.skips = false;
    }

    /// The complete lines appended since the last read, in order.
    pub(super) fn lines(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        // Told only by its lines: a file that cannot be read has none, for now.
        let _ = self.read(&mut lines);
        lines
    }

    fn read(&mut self, lines: &mut Vec<String>) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        let len = file.metadata()?.len();
        if len < self.offset {
            self.offset = 0;
            self.forget_line();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        while self.offset < len {
            let mut part = Vec::new();
            let read = file.by_ref().take(PART.min(len - self.offset)).read_to_end(&mut part)?;
            if read == 0 {
                break;
            }
            self.offset += read as u64;
            for piece in part.split_inclusive(|byte| *byte == b'\n') {
                self.skips |= self.pending_line.len() + piece.len() > MAX_LINE_BYTES;
                if !self.skips {
                    self.pending_line.extend(piece);
                }
                if piece.last() == Some(&b'\n') {
                    let line = String::from_utf8_lossy(&self.pending_line).trim_end().to_owned();
                    lines.extend(Some(line).filter(|line| !self.skips && !line.is_empty()));
                    self.forget_line();
                }
            }
        }
        Ok(())
    }
}

/// The folder in `kept` that goes by `id`, which an agent gave.
pub(super) fn folder_of(kept: &Path, id: &str) -> Option<PathBuf> {
    let id = id.trim();
    let names_a_folder = !id.is_empty() && !id.contains(['/', '\\']) && id != "." && id != "..";
    names_a_folder.then(|| kept.join(id))
}

/// What a call was given, as it is from `folder` if it is a path in there.
pub(super) fn from_folder(given: &Value, folder: &Path) -> Value {
    let path = given.as_str().map(|path| path.strip_prefix(r"\\?\").unwrap_or(path));
    let within = path.and_then(|path| Path::new(path).strip_prefix(folder).ok());
    within.filter(|path| !path.as_os_str().is_empty()).map_or_else(|| given.clone(), |path| json!(path))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn a_file_is_read_a_line_at_a_time_as_it_grows_and_afresh_once_it_is_cut() {
        let folder = std::env::temp_dir().join(format!("icebow-journal-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("tides.jsonl");
        let mut tail = Tail::new(path.clone());
        assert!(tail.lines().is_empty(), "it is not there yet");
        let mut file = File::create(&path).unwrap();
        file.write_all("low\r\n\nmar\u{e9}".as_bytes()).unwrap();
        assert_eq!(tail.lines(), ["low"]);
        file.write_all(b"e\nhigh\n").unwrap();
        assert_eq!(tail.lines(), ["mar\u{e9}e", "high"]);
        assert!(tail.lines().is_empty());
        std::fs::write(&path, "new\n").unwrap();
        assert_eq!(tail.lines(), ["new"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_long_line_is_read_whole_however_it_comes_and_one_too_long_not_even_in_part() {
        let path = std::env::temp_dir().join(format!("icebow-journal-long-{}", std::process::id()));
        let (mut file, mut tail) = (File::create(&path).unwrap(), Tail::new(path.clone()));
        let long = "x".repeat(MAX_LINE_BYTES / 2);
        file.write_all(long.as_bytes()).unwrap();
        assert!(tail.lines().is_empty());
        file.write_all(b"end\nnext\n").unwrap();
        assert_eq!(tail.lines(), [format!("{long}end"), "next".to_owned()]);
        for part in [&*long, &long, &long, "}\nlast\n"] {
            file.write_all(part.as_bytes()).unwrap();
            let lines = tail.lines();
            assert!(lines.is_empty() || lines == ["last"], "{}", lines[0].len());
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_path_is_told_from_the_folder_it_is_in() {
        let folder = std::env::temp_dir();
        let path = folder.join("moon.rs").to_string_lossy().into_owned();
        assert_eq!(from_folder(&json!(path), &folder), "moon.rs");
        assert_eq!(from_folder(&json!(format!(r"\\?\{path}")), &folder), "moon.rs");
        assert_eq!(from_folder(&json!(folder), &folder), json!(folder));
        assert_eq!(from_folder(&json!(3), &folder), 3);
    }
}
