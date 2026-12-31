//! What Antigravity remembers. It keeps a session as the database `conversations/<id>.db`, and what its
//! tools said that was too long for that, with the pictures it was given and what it wrote for itself,
//! in `brain/<id>`. Both name places as they were there, which it finds here by itself once it is told
//! of the move: the database holds them in a form of its own, where they cannot be changed.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, backup::Backup};

use crate::files::carry::parcel::{self, Parcel};

/// What the parts are called in a parcel.
const CONVERSATION: &str = "memory/conversation.db";
const BRAIN: &str = "memory/brain";
/// How many pages of the database are copied at a time, and how long another that writes is let be.
const PAGES: i32 = 1_024;
const LETS_BE: Duration = Duration::from_millis(20);

fn conversation(kept: &Path, agent_session: &str) -> PathBuf {
    kept.join("conversations").join(format!("{agent_session}.db"))
}

fn brain(kept: &Path, agent_session: &str) -> PathBuf {
    kept.join("brain").join(agent_session)
}

pub(super) fn remembers(kept: &Path, agent_session: &str) -> bool {
    conversation(kept, agent_session).is_file()
}

/// Has what it remembers of `agent_session` go along in `parcel`, with its database made one file in
/// `out`, and names the files that are too large for that.
pub(super) fn pack(kept: &Path, agent_session: &str, out: &Path, parcel: &mut Parcel) -> Result<Vec<String>> {
    let whole = out.join("conversation.db");
    copy_database(&conversation(kept, agent_session), &whole).context("could not read what its agent remembers")?;
    parcel.needs(CONVERSATION, &whole);
    // It can go on without any one of these, which can be huge or have names only one system allows.
    Ok(parcel.takes(BRAIN, &brain(kept, agent_session)))
}

/// Copies a database whole: the latest of one whose agent was stopped is in a file beside it still.
fn copy_database(from: &Path, to: &Path) -> rusqlite::Result<()> {
    let from = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let mut to = Connection::open(to)?;
    Backup::new(&from, &mut to)?.run_to_completion(PAGES, LETS_BE, None)?;
    // One file is all of it.
    to.pragma_update(None, "journal_mode", "delete")
}

/// Puts what [`pack`] had go along, opened in `came`, into `kept`. The database takes the place of the one
/// here of a session that comes back, and the files go beside those here: some may have stayed when it
/// left, and are nowhere else.
pub(super) fn unpack(kept: &Path, agent_session: &str, came: &Path) -> Result<()> {
    let to = conversation(kept, agent_session);
    clear(&to).with_context(|| format!("could not replace {}", to.display()))?;
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    }
    std::fs::copy(came.join(CONVERSATION), &to).with_context(|| format!("could not write {}", to.display()))?;
    parcel::settle(came, BRAIN, &brain(kept, agent_session));
    Ok(())
}

pub(super) fn forget(kept: &Path, agent_session: &str) {
    let _ = clear(&conversation(kept, agent_session));
    let _ = std::fs::remove_dir_all(brain(kept, agent_session));
}

/// Removes a database with what is kept beside it, which would be taken for a part of the next one.
fn clear(database: &Path) -> std::io::Result<()> {
    for beside in ["-wal", "-shm", ""] {
        let mut file = database.as_os_str().to_owned();
        file.push(beside);
        match std::fs::remove_file(file) {
            Err(why) if why.kind() != ErrorKind::NotFound => return Err(why),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent::memory::Memory, files::Repath};

    fn said(database: &Path) -> Vec<String> {
        let db = Connection::open(database).unwrap();
        let mut said = db.prepare("SELECT words FROM steps ORDER BY idx").unwrap();
        said.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    }

    fn put(words: &str, at: &Path) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, words).unwrap();
    }

    #[test]
    fn what_antigravity_remembers_comes_whole_from_where_it_was_stopped_to_what_was_there_before() {
        let home = std::env::temp_dir().join(format!("icebow-memory-agy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (here, there) = (home.join("here"), home.join("there"));
        let from = conversation(&here, "s-1");
        std::fs::create_dir_all(from.parent().unwrap()).unwrap();
        // While this is open, what was written last is not in the database itself yet, as of one stopped.
        let open = Connection::open(&from).unwrap();
        open.pragma_update(None, "journal_mode", "wal").unwrap();
        open.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, words); INSERT INTO steps VALUES (1, 'ebb')")
            .unwrap();
        assert!(std::fs::metadata(from.with_file_name("s-1.db-wal")).unwrap().len() > 0);
        let output = Path::new(".system_generated").join("steps").join("7").join("output.txt");
        put("04:12", &brain(&here, "s-1").join(&output));

        // What is here of it from before was stopped too, and a file of it was too large to leave.
        let (to, beside) = (conversation(&there, "s-1"), brain(&there, "s-1"));
        for file in ["s-1.db", "s-1.db-wal", "s-1.db-shm"] {
            put("old", &to.with_file_name(file));
        }
        put("old", &beside.join(&output));
        put("huge", &beside.join("stayed.log"));
        let (here, there) = (Memory::Antigravity(here), Memory::Antigravity(there));
        assert!(here.remembers("s-1") && !here.remembers("s-2"));
        let mut along = Parcel::default();
        let (remembered, _) = here.pack("s-1", &home, &mut along).unwrap().unwrap();
        along.write(&home.join("parcel"), &()).unwrap();
        drop(open);
        parcel::open::<()>(&home.join("parcel"), &home.join("way")).unwrap();
        there.unpack(&remembered, Path::new("tides"), &home.join("way"), &Repath::default()).unwrap();
        assert_eq!(said(&to), ["ebb"]);
        assert_eq!(std::fs::read_to_string(beside.join(&output)).unwrap(), "04:12");
        assert_eq!(std::fs::read_to_string(beside.join("stayed.log")).unwrap(), "huge");

        there.forget(&remembered, Path::new("tides"));
        assert!(!there.remembers("s-1") && !beside.exists());
        assert_eq!(here.pack("s-2", &home, &mut Parcel::default()).unwrap(), None);
        std::fs::remove_dir_all(home).unwrap();
    }
}
