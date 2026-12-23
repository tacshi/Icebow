use super::{StepGlyphKind, short_file_name};
use crate::i18n::{tr_args_string, tr_string};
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
            (Search, tr_args_string("app.step_command.search_query", &[("query", &query)]))
        }
        "find" if args.len() == 3 && matches!(args[1].as_str(), "-name" | "-iname") => {
            (Search, tr_args_string("app.step_command.find_name", &[("name", &args[2])]))
        }
        "cat" | "head" | "tail" | "sed" if !first.contains(['|', '>', '<', '$', '`']) => {
            let (path, range) = match args {
                [file] if tool != "sed" => (file, String::new()),
                [flag, range, file] if tool == "sed" && flag == "-n" => {
                    let (start, end) = range.strip_suffix('p')?.split_once(',')?;
                    (
                        file,
                        tr_args_string(
                            "app.step_command.lines_start_end",
                            &[("start", &start.parse::<u32>().ok()?), ("end", &end.parse::<u32>().ok()?)],
                        ),
                    )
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
            (
                Read,
                tr_args_string(
                    "app.step_command.read_filerange",
                    &[("file", &short_file_name(path)), ("range", &range)],
                ),
            )
        }
        "go" | "cargo" if args.first()? == "test" => {
            let target = match &args[1..] {
                [flag, package, ..] if flag == "-p" => package,
                [target, ..] if !target.starts_with('-') => target,
                _ => return None,
            };
            (Command, tr_args_string("app.step_command.test_target", &[("target", &target)]))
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
            (Command, tr_args_string("app.step_command.install_package", &[("package", &package)]))
        }
        "git" if args.first()?.as_str() == "diff" => (
            Command,
            tr_args_string("app.step_command.check_diff_args", &[("args", &args[1..].join(" "))]).trim_end().to_owned(),
        ),
        "python" | "python3" if first.contains("<<") && args.first()? == "-" => {
            (Command, tr_string("app.step_command.run_python_script"))
        }
        _ => return None,
    };
    if more {
        label.push_str(" …");
    }
    Some((kind, label.into()))
}

fn lines(tool: &str, n: &str) -> Option<String> {
    let key = if tool == "head" { "app.step.first_lines" } else { "app.step.last_lines" };
    Some(tr_args_string(key, &[("n", &n.parse::<u32>().ok()?)]))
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
