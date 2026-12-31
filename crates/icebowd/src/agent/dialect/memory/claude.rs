//! What Claude Code remembers. It keeps a session as `projects/<folder it works in>/<id>.jsonl`, what
//! its tools said that was too long for that in a folder beside it, and its to-do list in `tasks/<id>`.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::files::{Repath, carry::parcel::Parcel};

/// What the parts are called in a parcel.
const SESSION: &str = "memory/session.jsonl";
const BESIDE: &str = "memory/beside";
const TASKS: &str = "memory/tasks";

/// Where Claude Code keeps what it does, for an agent started with `env`.
pub(super) fn folder(env: &BTreeMap<String, String>) -> Option<PathBuf> {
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

/// The folder in `kept` that holds the history of `agent_session`, the latest written if several do.
fn holds(kept: &Path, agent_session: &str) -> Option<PathBuf> {
    let file = format!("{agent_session}.jsonl");
    let projects = std::fs::read_dir(kept.join("projects")).ok()?;
    let written = |folder: &PathBuf| std::fs::metadata(folder.join(&file)).and_then(|about| about.modified()).ok();
    let folders = projects.flatten().map(|entry| entry.path()).filter(|folder| folder.join(&file).is_file());
    folders.max_by_key(written)
}

pub(super) fn remembers(kept: &Path, agent_session: &str) -> bool {
    holds(kept, agent_session).is_some()
}

/// The folder Claude Code keeps the sessions in that work in `folder` here, which is there already.
fn project_of(kept: &Path, folder: &Path) -> PathBuf {
    let folder = crate::files::strip_verbatim_prefix(&folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf()));
    kept.join("projects").join(slug(&folder))
}

/// Has what it remembers of `agent_session` go along in `parcel`, and says which folder that is in.
pub(super) fn pack(kept: &Path, agent_session: &str, parcel: &mut Parcel) -> Result<PathBuf> {
    let folder = holds(kept, agent_session).context("its agent does not remember it any more")?;
    parcel.needs(SESSION, &folder.join(format!("{agent_session}.jsonl")));
    for (name, from) in [(BESIDE, folder.join(agent_session)), (TASKS, kept.join("tasks").join(agent_session))] {
        if from.is_dir() {
            parcel.needs(name, &from);
        }
    }
    Ok(folder)
}

/// Puts what [`pack`] had go along from the folder `kept_in` there, opened in `came`, into `kept`, for a
/// session that works in `folder` here, with the places it names as they are here.
pub(super) fn unpack(
    kept: &Path,
    agent_session: &str,
    kept_in: Option<&str>,
    folder: &Path,
    came: &Path,
    places: &Repath,
) -> Result<()> {
    let project = project_of(kept, folder);
    let mut places = places.clone();
    if let Some(kept_in) = kept_in {
        places = places.folder(kept_in, &project.to_string_lossy());
    }
    std::fs::create_dir_all(&project).with_context(|| format!("could not make {}", project.display()))?;
    copy_file(&came.join(SESSION), &project.join(format!("{agent_session}.jsonl")), &places)?;
    copy_all(&came.join(BESIDE), &project.join(agent_session), &places)?;
    copy_all(&came.join(TASKS), &kept.join("tasks").join(agent_session), &places)
}

/// Copies a folder, if it is there, with the `places` its files of words name as they are here.
fn copy_all(from: &Path, to: &Path, places: &Repath) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(from) else { return Ok(()) };
    for entry in entries.flatten() {
        let (kind, to) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_all(&entry.path(), &to, places)?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &to, places)?;
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path, places: &Repath) -> Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    }
    let held = std::fs::read(from).with_context(|| format!("could not read {}", from.display()))?;
    let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let changed = match String::from_utf8(held) {
        Ok(text) => places.file(&name, &text).into_bytes(),
        Err(binary) => binary.into_bytes(),
    };
    std::fs::write(to, changed).with_context(|| format!("could not write {}", to.display()))
}

pub(super) fn forget(kept: &Path, agent_session: &str, folder: &Path) {
    let project = project_of(kept, folder);
    let _ = std::fs::remove_file(project.join(format!("{agent_session}.jsonl")));
    let _ = std::fs::remove_dir_all(project.join(agent_session));
    let _ = std::fs::remove_dir(project);
    let _ = std::fs::remove_dir_all(kept.join("tasks").join(agent_session));
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{agent::memory::Memory, files::carry::parcel};

    #[test]
    fn what_claude_remembers_is_found_again_in_the_folder_the_session_works_in_there() {
        let home = std::env::temp_dir().join(format!("icebow-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (here, there) = (Memory::Claude(home.join("here")), Memory::Claude(home.join("there")));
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

        assert!(here.remembers("s-1") && !there.remembers("s-1") && !here.remembers("s-2"));
        let mut along = Parcel::default();
        let (remembered, _) = here.pack("s-1", &home, &mut along).unwrap().unwrap();
        along.write(&home.join("parcel"), &()).unwrap();
        parcel::open::<()>(&home.join("parcel"), &home.join("way")).unwrap();
        let folder = under(&home, "work/tides");
        std::fs::create_dir_all(&folder).unwrap();
        let places = Repath::default().folder("/code/tides", &folder.to_string_lossy());
        there.unpack(&remembered, &folder, &home.join("way"), &places).unwrap();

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

        there.forget(&remembered, &folder);
        assert!(!at.exists() && !home.join("there/tasks/s-1").exists() && !there.remembers("s-1"));
        assert_eq!(here.pack("s-2", &home, &mut Parcel::default()).unwrap(), None);
        let _ = std::fs::remove_dir_all(home);
    }
}
