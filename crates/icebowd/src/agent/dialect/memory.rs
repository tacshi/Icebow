//! What an agent remembers of a session, as its own app keeps it, taken from one computer to another:
//! the session goes on there as if it had never been anywhere else. Only for agents known to pick it
//! up; any other is told what came before.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::is_claude_command;
use crate::files::Repath;

/// Claude Code keeps a session as `projects/<folder it works in>/<id>.jsonl`, what its tools said that
/// was too long for that in a folder beside it, and its to-do list in `tasks/<id>`.
const CLAUDE: &str = "claude";

/// What an agent remembers of a session, on its way to another computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Remembered {
    /// What the agent knows the session by.
    pub session: String,
    /// The folder it was kept in there, which the agent names where it kept more than it said.
    kept_in: String,
}

/// Which memory the agent `command` starts can go on from, if it is one that can be taken along.
pub(crate) fn kind(command: &[String]) -> Option<&'static str> {
    is_claude_command(command).then_some(CLAUDE)
}

/// Where Claude Code keeps what it does, for an agent started with `env`.
fn claude_folder(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let named = env.get("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    named
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from))
        .or_else(|| crate::projects::home_dir().map(|home| home.join(".claude")))
}

/// The name of the folder Claude Code keeps the sessions of `folder` in.
fn slug(folder: &Path) -> String {
    let named = folder.to_string_lossy();
    named.chars().map(|letter| if letter.is_ascii_alphanumeric() { letter } else { '-' }).collect()
}

fn plain(agent_session: &str) -> Result<()> {
    let letters = agent_session.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if agent_session.is_empty() || !letters {
        bail!("its agent names the session in a way that cannot be taken along")
    }
    Ok(())
}

/// The folder of the agent's that holds the history of `agent_session`, the latest written if several do.
fn holds(env: &BTreeMap<String, String>, agent_session: &str) -> Option<PathBuf> {
    let file = format!("{agent_session}.jsonl");
    let projects = std::fs::read_dir(claude_folder(env)?.join("projects")).ok()?;
    let written = |folder: &PathBuf| std::fs::metadata(folder.join(&file)).and_then(|about| about.modified()).ok();
    let folders = projects.flatten().map(|entry| entry.path()).filter(|folder| folder.join(&file).is_file());
    folders.max_by_key(written)
}

/// Whether the agent still remembers `agent_session`: it clears what is old by itself.
pub(crate) fn remembers(env: &BTreeMap<String, String>, agent_session: &str) -> bool {
    plain(agent_session).is_ok() && holds(env, agent_session).is_some()
}

/// The folder Claude Code keeps the sessions in that work in `folder` here, which is there already.
fn project_of(kept: &Path, folder: &Path) -> PathBuf {
    let folder = crate::files::strip_verbatim_prefix(&folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf()));
    kept.join("projects").join(slug(&folder))
}

/// Copies what the agent remembers of `agent_session`, if anything, into the folder `into`.
pub(crate) fn pack(env: &BTreeMap<String, String>, agent_session: &str, into: &Path) -> Result<Option<Remembered>> {
    plain(agent_session)?;
    let (Some(kept), Some(folder)) = (claude_folder(env), holds(env, agent_session)) else { return Ok(None) };
    std::fs::create_dir_all(into)?;
    std::fs::copy(folder.join(format!("{agent_session}.jsonl")), into.join("session.jsonl"))
        .context("could not read what its agent remembers")?;
    copy_all(&folder.join(agent_session), &into.join("beside"), &|_, text| text)?;
    copy_all(&kept.join("tasks").join(agent_session), &into.join("tasks"), &|_, text| text)?;
    let kept_in = folder.to_string_lossy().into_owned();
    Ok(Some(Remembered { session: agent_session.to_owned(), kept_in }))
}

/// Puts what [`pack`] took into `from` where the agent looks for it, for a session that works in
/// `folder` here, with the places it names as they are here.
pub(crate) fn unpack(
    env: &BTreeMap<String, String>,
    remembered: &Remembered,
    folder: &Path,
    from: &Path,
    places: &Repath,
) -> Result<()> {
    let agent_session = remembered.session.as_str();
    plain(agent_session)?;
    let kept = claude_folder(env).context("this computer has no home folder to keep it in")?;
    let project = project_of(&kept, folder);
    let places = places.clone().folder(&remembered.kept_in, &project.to_string_lossy());
    std::fs::create_dir_all(&project).with_context(|| format!("could not make {}", project.display()))?;
    let renamed = |name: &str, text: String| {
        if name.ends_with(".jsonl") {
            let mut all: String = text.lines().map(|line| places.line(line) + "\n").collect();
            if !text.ends_with('\n') {
                all.pop();
            }
            all
        } else if name.ends_with(".json") {
            places.line(&text)
        } else {
            places.text(&text)
        }
    };
    copy_file(&from.join("session.jsonl"), &project.join(format!("{agent_session}.jsonl")), &renamed)?;
    copy_all(&from.join("beside"), &project.join(agent_session), &renamed)?;
    copy_all(&from.join("tasks"), &kept.join("tasks").join(agent_session), &renamed)
}

/// Clears what [`unpack`] put where the agent looks for it, of a session that does not go on here.
pub(crate) fn forget(env: &BTreeMap<String, String>, remembered: &Remembered, folder: &Path) {
    let agent_session = remembered.session.as_str();
    let Some(kept) = claude_folder(env).filter(|_| plain(agent_session).is_ok()) else { return };
    let project = project_of(&kept, folder);
    let _ = std::fs::remove_file(project.join(format!("{agent_session}.jsonl")));
    let _ = std::fs::remove_dir_all(project.join(agent_session));
    let _ = std::fs::remove_dir(project);
    let _ = std::fs::remove_dir_all(kept.join("tasks").join(agent_session));
}

type Change<'a> = &'a dyn Fn(&str, String) -> String;

/// Copies a folder, if it is there, with `change` made to what each file of words says.
fn copy_all(from: &Path, to: &Path, change: Change<'_>) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(from) else { return Ok(()) };
    for entry in entries.flatten() {
        let (kind, to) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_all(&entry.path(), &to, change)?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &to, change)?;
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path, change: Change<'_>) -> Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    }
    let held = std::fs::read(from).with_context(|| format!("could not read {}", from.display()))?;
    let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let changed = match String::from_utf8(held) {
        Ok(text) => change(&name, text).into_bytes(),
        Err(binary) => binary.into_bytes(),
    };
    std::fs::write(to, changed).with_context(|| format!("could not write {}", to.display()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn what_claude_remembers_is_found_again_in_the_folder_the_session_works_in_there() {
        let home = std::env::temp_dir().join(format!("icebow-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let env = |name: &str| {
            BTreeMap::from([("CLAUDE_CONFIG_DIR".to_owned(), home.join(name).to_string_lossy().into_owned())])
        };
        let (here, there) = (env("here"), env("there"));
        // Claude Code names what it kept as the system does, with its own separators.
        let under = |at: &Path, path: &str| path.split('/').fold(at.to_path_buf(), |at, part| at.join(part));
        let project = under(&home, "here/projects/-code-tides");
        let more = under(&project, "s-1/tool-results/t.txt");
        std::fs::create_dir_all(more.parent().unwrap()).unwrap();
        let words = format!("Read /code/tides/a.txt, the rest is in {}", more.display());
        let line = json!({ "type": "user", "cwd": "/code/tides", "message": { "content": words } });
        std::fs::write(project.join("s-1.jsonl"), format!("{line}\n")).unwrap();
        std::fs::write(&more, "/code/tides/a.txt: 04:12\n").unwrap();
        std::fs::create_dir_all(home.join("here/tasks/s-1")).unwrap();
        std::fs::write(home.join("here/tasks/s-1/1.json"), r#"{"subject":"Tides"}"#).unwrap();

        assert!(remembers(&here, "s-1") && !remembers(&there, "s-1") && !remembers(&here, "s-2"));
        let remembered = pack(&here, "s-1", &home.join("way")).unwrap().unwrap();
        let folder = under(&home, "work/tides");
        std::fs::create_dir_all(&folder).unwrap();
        let places = Repath::default().folder("/code/tides", &folder.to_string_lossy());
        unpack(&there, &remembered, &folder, &home.join("way"), &places).unwrap();

        let at = home
            .join("there/projects")
            .join(slug(&crate::files::strip_verbatim_prefix(&folder.canonicalize().unwrap())));
        let kept = std::fs::read_to_string(at.join("s-1.jsonl")).unwrap();
        let read: Value = serde_json::from_str(kept.trim_end()).unwrap();
        assert_eq!(read["cwd"], folder.to_string_lossy().as_ref());
        assert!(kept.ends_with('\n') && !kept.contains("/code/tides/"));
        let beside = std::fs::read_to_string(at.join("s-1/tool-results/t.txt")).unwrap();
        assert!(beside.starts_with(&*folder.to_string_lossy()), "{beside}");
        assert!(home.join("there/tasks/s-1/1.json").is_file());
        // What was too long to be said is read from where it is now.
        let said = read["message"]["content"].as_str().unwrap();
        let (_, named) = said.split_once("the rest is in ").unwrap();
        assert_eq!(std::fs::read_to_string(named).unwrap(), beside);

        forget(&there, &remembered, &folder);
        assert!(!at.exists() && !home.join("there/tasks/s-1").exists() && !remembers(&there, "s-1"));
        assert_eq!(pack(&here, "s-2", &home.join("none")).unwrap(), None);
        assert!(pack(&here, "../s-1", &home.join("none")).is_err());
        let _ = std::fs::remove_dir_all(home);
    }
}
