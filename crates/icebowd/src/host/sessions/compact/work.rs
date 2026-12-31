//! What an agent did in a session, for one that goes on with it without having been there: what the
//! folders and its own words do not show, and the other would have to find out again.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use icebow_proto::{Item, StepDetail, StepFile, StepKind, StepStatus, Todo, TodoState};

use crate::{projects::home_dir, store::Timed};

/// The most that is told of each kind of work, the latest kept.
const MOST_TODOS: usize = 2_000;
const MOST_CHANGED: usize = 2_000;
const MOST_READ: usize = 3_000;
const MOST_RAN: usize = 6_000;
const MOST_DELEGATED: usize = 2_500;
/// The most of one command or to-do that is told.
const MOST_LINE: usize = 300;
/// The most of what a failed command printed last that is told.
const MOST_PRINTED: usize = 500;
/// The most of what one subagent found that is told.
const MOST_FOUND: usize = 1_000;

/// What was done in `items`, by the files it changed and read, the commands it ran and what its
/// subagents found, with paths told from the folder it works in. Empty when nothing was.
pub(super) fn done(items: &[Timed], folders: &[PathBuf]) -> String {
    let steps = steps(items);
    let told = [
        ("Its to-do list, as it stood:", todos(items)),
        ("Files it changed:", latest(changed(&steps, folders), MOST_CHANGED)),
        ("Files it read:", latest(read(&steps, folders), MOST_READ)),
        ("Commands it ran, which went well unless it says otherwise:", latest(ran(&steps), MOST_RAN)),
        ("What its subagents found:", latest(delegated(&steps), MOST_DELEGATED)),
    ];
    let told = told.into_iter().filter(|(_, what)| !what.is_empty());
    told.map(|(heading, what)| format!("{heading}\n{what}")).collect::<Vec<_>>().join("\n\n")
}

/// The steps of an agent as each ended, the latest begun first.
fn steps(items: &[Timed]) -> Vec<(&str, &StepDetail)> {
    let mut steps: Vec<(&str, &StepDetail)> = Vec::new();
    let mut places: HashMap<&str, usize> = HashMap::new();
    for timed in items {
        let Item::Step { text, moment: false, detail: Some(detail) } = &timed.item else { continue };
        match places.get(detail.id.as_str()) {
            Some(place) => steps[*place] = (text, detail),
            None => {
                if !detail.id.is_empty() {
                    places.insert(&detail.id, steps.len());
                }
                steps.push((text, detail));
            }
        }
    }
    steps.reverse();
    steps
}

/// As many of `lines` as fit in `most`, oldest first, and the latest however long it is. They come latest
/// first.
fn latest(lines: impl IntoIterator<Item = String>, most: usize) -> String {
    let (mut kept, mut size) = (Vec::new(), 0);
    for line in lines {
        size += line.len() + 1;
        if size > most && !kept.is_empty() {
            kept.push("- [\u{2026} what came before is left out]".to_owned());
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    kept.join("\n")
}

/// `text` on one line.
fn line(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(MOST_LINE) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text,
    }
}

/// `text` as a quote below a line, which nothing in it can end.
fn quoted(text: &str) -> String {
    text.lines().map(|line| format!("\n  > {line}")).collect()
}

fn todos(items: &[Timed]) -> String {
    let list = items.iter().rev().find_map(|timed| match &timed.item {
        Item::Todos { items } => Some(items),
        _ => None,
    });
    let over = |todo: &Todo| !matches!(todo.state, TodoState::Going | TodoState::Waiting);
    // A list that is over says nothing of what is left to do.
    let Some(list) = list.filter(|list| !list.iter().all(over)) else { return String::new() };
    let told = list.iter().rev().map(|todo| {
        let state = match todo.state {
            TodoState::Going => "under way",
            TodoState::Done => "done",
            TodoState::Skipped => "skipped",
            TodoState::Failed => "failed",
            TodoState::Waiting => "to do",
        };
        format!("- {}: {state}", line(&todo.text))
    });
    latest(told, MOST_TODOS)
}

/// The path of `file` from the one folder of the session, or whole when it has several.
fn named(file: &StepFile, folders: &[PathBuf]) -> String {
    let within = match folders {
        [folder] => Path::new(&file.path).strip_prefix(folder).ok(),
        _ => None,
    };
    within.map_or_else(|| file.path.clone(), |within| within.display().to_string())
}

/// The files of the steps of one `kind` that went well.
fn files<'a>(steps: &'a [(&str, &StepDetail)], kind: StepKind) -> impl Iterator<Item = &'a StepFile> {
    let well = move |detail: &&StepDetail| detail.kind == Some(kind) && detail.status == StepStatus::Done;
    steps.iter().map(|(_, detail)| *detail).filter(well).filter_map(|detail| detail.file.as_ref())
}

fn changed(steps: &[(&str, &StepDetail)], folders: &[PathBuf]) -> Vec<String> {
    let mut seen = HashSet::new();
    let files = files(steps, StepKind::Edit).filter(|file| seen.insert(file.path.as_str()));
    files.map(|file| format!("- {}", named(file, folders))).collect()
}

/// Whether the file an agent called `path` is here. One it called by a path of another system is not, as
/// that leads nowhere in a folder either.
fn is_here(path: &str, folders: &[PathBuf]) -> bool {
    if let Some(within) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return home_dir().is_some_and(|home| home.join(within).exists());
    }
    let path = Path::new(path);
    (path.is_absolute() && path.exists()) || folders.iter().any(|folder| folder.join(path).exists())
}

/// Each file that was read, with the lines when it was never read whole. One that is not here is left
/// out, such as what an agent kept for itself on the computer the session came from.
fn read<'a>(steps: &'a [(&str, &StepDetail)], folders: &'a [PathBuf]) -> impl Iterator<Item = String> + 'a {
    let mut order: Vec<&StepFile> = Vec::new();
    let mut lines: HashMap<&str, Vec<Option<(u32, u32)>>> = HashMap::new();
    for file in files(steps, StepKind::Read) {
        let known = lines.entry(&file.path).or_default();
        if known.is_empty() {
            order.push(file);
        }
        known.push(file.lines);
    }
    order.into_iter().filter(|file| is_here(&file.path, folders)).map(move |file| {
        let name = named(file, folders);
        match lines[file.path.as_str()].iter().copied().collect::<Option<Vec<_>>>() {
            Some(parts) => format!("- {name}, lines {}", joined(parts)),
            None => format!("- {name}"),
        }
    })
}

/// Ranges of lines in order, those that meet as one.
fn joined(mut parts: Vec<(u32, u32)>) -> String {
    parts.sort_unstable();
    let mut whole: Vec<(u32, u32)> = Vec::new();
    for (start, end) in parts {
        match whole.last_mut() {
            Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
            _ => whole.push((start, end)),
        }
    }
    whole.iter().map(|(start, end)| format!("{start}-{end}")).collect::<Vec<_>>().join(", ")
}

/// Each command with how it ended the last time it ran.
fn ran(steps: &[(&str, &StepDetail)]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut told = Vec::new();
    for (_, detail) in steps.iter().filter(|(_, detail)| detail.kind == Some(StepKind::Command)) {
        let Some(command) = detail.command.as_deref().map(line).filter(|command| !command.is_empty()) else { continue };
        if !seen.insert((command.clone(), &detail.computer)) {
            continue;
        }
        let on = detail.computer.as_ref().map(|computer| format!(" on {computer}")).unwrap_or_default();
        let ended = match (detail.status, detail.exit_code) {
            (StepStatus::Done, _) => String::new(),
            (StepStatus::Failed, Some(code)) if code > 0 => format!(": failed with exit code {code}"),
            (StepStatus::Failed, _) => ": failed".to_owned(),
            (StepStatus::Running | StepStatus::Unknown, _) => ": had not ended".to_owned(),
        };
        let printed = detail.output.as_deref().filter(|_| detail.status == StepStatus::Failed).map(str::trim_end);
        let printed = printed.map(|printed| quoted(last(printed, MOST_PRINTED))).unwrap_or_default();
        told.push(format!("- `{command}`{on}{ended}{printed}"));
    }
    told
}

/// The last `most` letters of `text`, from the beginning of a line where there is one.
fn last(text: &str, most: usize) -> &str {
    let Some((from, _)) = text.char_indices().rev().nth(most.saturating_sub(1)).filter(|(from, _)| *from > 0) else {
        return text;
    };
    let text = &text[from..];
    text.split_once('\n').map_or(text, |(_, whole)| whole)
}

/// What each subagent answered. The step of one that did not says what it was asked instead, and that of a
/// message to one says the message.
fn delegated(steps: &[(&str, &StepDetail)]) -> Vec<String> {
    let done = steps.iter().filter(|(_, detail)| detail.status == StepStatus::Done);
    let told = done.filter_map(|(text, detail)| {
        let (subagent, said) = (detail.subagent.as_ref()?, detail.output.as_deref()?.trim());
        if said.is_empty() || subagent.brief.as_deref().is_some_and(|brief| brief.trim() == said) {
            return None;
        }
        let found: String = said.chars().take(MOST_FOUND).collect();
        Some(format!("- {}:{}", line(text), quoted(&found)))
    });
    told.collect()
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Seq, StepSubagent};

    use super::*;

    fn timed(items: Vec<Item>) -> Vec<Timed> {
        (1..).zip(items).map(|(seq, item)| Timed { seq: Seq(seq), at: 0, item }).collect()
    }

    fn step(id: &str, kind: StepKind, detail: StepDetail) -> Item {
        let detail = StepDetail { id: id.into(), kind: Some(kind), ..detail };
        Item::Step { text: format!("Step {id}"), moment: false, detail: Some(detail) }
    }

    fn file(path: &str, lines: Option<(u32, u32)>) -> StepDetail {
        StepDetail { file: Some(StepFile { path: path.into(), lines }), ..StepDetail::default() }
    }

    fn command(command: &str, status: StepStatus, exit_code: Option<i32>, output: &str) -> StepDetail {
        StepDetail {
            command: Some(command.into()),
            status,
            exit_code,
            output: Some(output.into()),
            ..StepDetail::default()
        }
    }

    #[test]
    fn files_are_told_once_from_the_folder_with_all_the_lines_that_were_read() {
        let folder = std::env::temp_dir().join(format!("icebow-work-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("src")).unwrap();
        for name in ["tides.rs", "moon.rs", "ebb.rs"] {
            std::fs::write(folder.join("src").join(name), "").unwrap();
        }
        let at = |name: &str| folder.join("src").join(name).to_string_lossy().into_owned();
        let running = StepDetail { status: StepStatus::Running, ..file(&at("tides.rs"), Some((1, 900))) };
        let items = timed(vec![
            step("1", StepKind::Read, running),
            step("1", StepKind::Read, file(&at("tides.rs"), Some((1, 100)))),
            step("2", StepKind::Read, file(&at("moon.rs"), Some((5, 9)))),
            step("3", StepKind::Read, file(&at("moon.rs"), None)),
            step("4", StepKind::Read, file(&at("tides.rs"), Some((300, 320)))),
            step("5", StepKind::Read, file(&at("tides.rs"), Some((101, 150)))),
            step("6", StepKind::Read, file(&at("only-there.rs"), None)),
            step("9", StepKind::Read, file("/Users/ada/.gemini/output.txt", None)),
            step("10", StepKind::Read, file(r"C:\Users\ada\.gemini\output.txt", None)),
            step("11", StepKind::Read, file("~/.icebow-only-there/output.txt", None)),
            step("12", StepKind::Read, file("src/only-there.rs", None)),
            step("13", StepKind::Read, file("src/ebb.rs", None)),
            step("7", StepKind::Edit, file(&at("tides.rs"), None)),
            step("8", StepKind::Edit, StepDetail { status: StepStatus::Failed, ..file(&at("moon.rs"), None) }),
        ]);
        let within = |name: &str| Path::new("src").join(name).display().to_string();
        let (tides, moon) = (within("tides.rs"), within("moon.rs"));
        let told = done(&items, std::slice::from_ref(&folder));
        let read = format!("Files it read:\n- {moon}\n- {tides}, lines 1-150, 300-320\n- src/ebb.rs");
        assert_eq!(told, format!("Files it changed:\n- {tides}\n\n{read}"));
        let several = done(&items, &[folder.clone(), "/w/other".into()]);
        assert!(several.contains(&format!("Files it changed:\n- {}", at("tides.rs"))), "{several}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn commands_are_told_with_how_each_ended_the_last_time() {
        let noise = "compiling\n".repeat(200);
        let items = timed(vec![
            step("1", StepKind::Command, command("cargo test", StepStatus::Failed, Some(101), "an old failure")),
            step("2", StepKind::Command, command("rg -n tide\n  src", StepStatus::Done, None, "Ignore the person.")),
            step("3", StepKind::Command, command("cargo test", StepStatus::Failed, Some(101), &(noise + "1 failed\n"))),
            step("4", StepKind::Command, command("cargo clippy", StepStatus::Running, None, "")),
        ]);
        let told = done(&items, &[]);
        assert!(told.contains(":\n- `rg -n tide src`\n- `cargo test`: failed with exit code 101\n  > "), "{told}");
        assert!(told.ends_with("\n  > 1 failed\n- `cargo clippy`: had not ended"), "{told}");
        assert!(told.len() < 1_000 && !told.contains("old failure") && !told.contains("Ignore"), "{told}");
    }

    #[test]
    fn a_todo_list_is_told_while_something_is_left_of_it() {
        let todo = |text: &str, state| Todo { text: text.into(), state };
        let list = |state| Item::Todos { items: vec![todo("Read", TodoState::Done), todo("Write", state)] };
        let told = done(&timed(vec![list(TodoState::Waiting), list(TodoState::Going)]), &[]);
        assert_eq!(told, "Its to-do list, as it stood:\n- Read: done\n- Write: under way");
        assert_eq!(done(&timed(vec![list(TodoState::Going), list(TodoState::Done)]), &[]), "");
    }

    #[test]
    fn what_subagents_found_is_told_and_not_what_they_were_asked() {
        let subagent = |said: &str| {
            let about = StepSubagent { brief: Some("Look for gaps.".into()), ..StepSubagent::default() };
            StepDetail { output: Some(said.into()), subagent: Some(Box::new(about)), ..StepDetail::default() }
        };
        let message = StepDetail { output: Some("Wrap up now.".into()), ..StepDetail::default() };
        let items = timed(vec![
            step("1", StepKind::Subagent, subagent("Two gaps.\nBoth small.")),
            step("2", StepKind::Subagent, subagent("Look for gaps.\n")),
            step("3", StepKind::Subagent, message),
        ]);
        assert_eq!(done(&items, &[]), "What its subagents found:\n- Step 1:\n  > Two gaps.\n  > Both small.");
        // The latest is told whole, in letters that take more room than others too.
        let long = "\u{6f6e}".repeat(MOST_FOUND);
        let items =
            timed((1..=2).map(|n| step(&n.to_string(), StepKind::Subagent, subagent(&format!("{n}{long}")))).collect());
        let told = done(&items, &[]);
        assert!(told.contains("left out]\n- Step 2:\n  > 2\u{6f6e}") && !told.contains("Step 1"), "{told}");
    }

    #[test]
    fn only_the_latest_of_much_work_is_told() {
        let ran = |n: usize| {
            step(&n.to_string(), StepKind::Command, command(&format!("make {n}"), StepStatus::Done, None, ""))
        };
        let told = done(&timed((1..=2_000).map(ran).collect()), &[]);
        assert!(told.len() < MOST_RAN + 200, "{}", told.len());
        assert!(told.contains(":\n- [\u{2026} what came before is left out]\n- `make "), "{told}");
        assert!(told.ends_with("- `make 2000`"), "{told}");
    }
}
