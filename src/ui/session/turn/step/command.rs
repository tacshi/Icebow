use super::{StepGlyphKind, short_file_name};
use StepGlyphKind::{Command, Read, Search};
use icebow_proto::StepDetail;
use nsh_core::prelude::SharedString;

/// Only replace generic Run labels when the original command is available in the drawer.
pub(in crate::ui::session) fn command_summary(
    text: &str,
    detail: Option<&StepDetail>,
) -> Option<(StepGlyphKind, SharedString)> {
    let title = text.strip_prefix("Run ")?;
    let command = detail?.command.as_deref()?.trim();
    if command.split_whitespace().take(2).ne(title.split_whitespace().take(2)) {
        return None;
    }
    let command = if command.starts_with("cd ") {
        let (dir, next) = command.split_once([';', '&'])?;
        if dir.contains(['|', '>', '<', '$', '`', '&', '\n']) || shell_words::split(dir).ok()?.len() != 2 {
            return None;
        }
        next.strip_prefix('&').unwrap_or(next).trim_start()
    } else {
        command
    };
    let (first, more) =
        command.split_once([';', '&', '\n']).map_or((command, false), |(first, rest)| (first, !rest.trim().is_empty()));
    if first.contains("\\") && !first.contains('\'') {
        return None;
    }
    let words = shell_words::split(first).ok()?;
    let (tool, args) = words.split_first()?;
    let (kind, mut label) = match tool.as_str() {
        "rg" | "grep" => {
            let mut args = args.iter();
            let query = loop {
                let arg = args.next()?;
                match arg.as_str() {
                    "-A" | "-B" | "-C" | "-g" | "-t" | "-m" | "--glob" => {
                        args.next()?;
                    }
                    "--" | "-e" => break args.next()?,
                    _ if arg.starts_with('-') && arg[1..].chars().all(|c| "nirwlsvEFHhABC0123456789".contains(c)) => (),
                    _ if arg.starts_with('-') => return None,
                    _ => break arg,
                }
            };
            if query.is_empty() || query == "|" {
                return None;
            }
            (Search, format!("Search {query}"))
        }
        "find" if args.len() == 3 && matches!(args[1].as_str(), "-name" | "-iname") => {
            (Search, format!("Find {}", args[2]))
        }
        "cat" | "head" | "tail" | "sed" if !first.contains(['|', '>', '<', '$', '`']) => {
            let (path, range) = match args {
                [file] if tool != "sed" => (file, String::new()),
                [flag, range, file] if tool == "sed" && flag == "-n" => {
                    let (start, end) = range.strip_suffix('p')?.split_once(',')?;
                    (file, format!(" · lines {}–{}", start.parse::<u32>().ok()?, end.parse::<u32>().ok()?))
                }
                [flag, n, file] if flag == "-n" && matches!(tool.as_str(), "head" | "tail") => (file, lines(tool, n)?),
                [flag, file] if matches!(tool.as_str(), "head" | "tail") => {
                    (file, lines(tool, flag.strip_prefix('-')?)?)
                }
                _ => return None,
            };
            if path.starts_with('-') || path.is_empty() {
                return None;
            }
            (Read, format!("Read {}{range}", short_file_name(path)))
        }
        "go" | "cargo" if args.first()? == "test" => {
            let target = match &args[1..] {
                [flag, package, ..] if flag == "-p" => package,
                [target, ..] if !target.starts_with('-') => target,
                _ => return None,
            };
            (Command, format!("Test {target}"))
        }
        "python" | "python3" if args.iter().take(3).eq(["-m", "pip", "install"]) => {
            let package = match &args[3..] {
                [flag, _, package, ..] if flag == "--target" => package,
                [package, ..] => package,
                _ => return None,
            };
            if package.starts_with('-') {
                return None;
            }
            (Command, format!("Install {package}"))
        }
        "git" if args.first()?.as_str() == "diff" => {
            (Command, format!("Check diff {}", args[1..].join(" ")).trim_end().to_owned())
        }
        "python" | "python3" if first.contains("<<") && args.first()? == "-" => {
            (Command, "Run Python script".to_owned())
        }
        _ => return None,
    };
    if more {
        label.push_str(" …");
    }
    Some((kind, label.into()))
}

fn lines(tool: &str, n: &str) -> Option<String> {
    let which = if tool == "head" { "first" } else { "last" };
    Some(format!(" · {which} {} lines", n.parse::<u32>().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_preserve_queries_and_mark_chains() {
        for (cmd, kind, label) in [
            ("cd src; grep -rn 'struct Plugin' .; cat log", Search, "Search struct Plugin …"),
            ("rg -n '登入|登出' locales", Search, "Search 登入|登出"),
            ("head -55 locales/catalog_gen.go", Read, "Read catalog_gen.go · first 55 lines"),
            ("cat src/session/mod.rs", Read, "Read session/mod.rs"),
            ("git diff --stat; git diff --check", Command, "Check diff --stat …"),
        ] {
            let detail = StepDetail { command: Some(cmd.into()), ..Default::default() };
            assert_eq!(command_summary(&format!("Run {cmd}"), Some(&detail)), Some((kind, label.into())));
            assert_eq!(command_summary("Run settings checks", Some(&detail)), None);
        }
        assert_eq!(command_summary("Run cat a.rs", None), None);
    }
}
