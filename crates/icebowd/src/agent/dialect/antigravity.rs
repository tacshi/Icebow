//! Where Antigravity (`agy`) keeps what it does.

use std::path::{Path, PathBuf};

/// The folder the agent run as `command` keeps its sessions in, for a person whose home is `home`.
pub(in crate::agent) fn data_folder(command: &[String], home: Option<&Path>) -> Option<PathBuf> {
    let gemini_flag = flag_value(command, &["--gemini-dir", "--gemini_dir"]);
    let app_data_flag = flag_value(command, &["--app-data-dir", "--app_data_dir"]);
    let gemini_dir = match gemini_flag {
        Some(raw) => match home {
            Some(h) => resolve_dir(h, raw, Some(h)),
            None => PathBuf::from(raw),
        },
        None => home?.join(".gemini"),
    };
    Some(match app_data_flag {
        Some(raw) => resolve_dir(&gemini_dir, raw, home),
        None => gemini_dir.join("antigravity-cli"),
    })
}

fn flag_value<'a>(command: &'a [String], names: &[&str]) -> Option<&'a str> {
    let mut iter = command.iter();
    while let Some(arg) = iter.next() {
        for &name in names {
            if arg == name {
                return iter.next().map(String::as_str).map(str::trim).filter(|s| !s.is_empty());
            }
            if let Some(rest) = arg.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
                let val = rest.trim();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn resolve_dir(base: &Path, raw: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = home
    {
        return home.join(rest);
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() { path } else { base.join(path) }
}
