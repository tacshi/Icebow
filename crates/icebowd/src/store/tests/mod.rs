//! What a host keeps, subject by subject.

mod beginning;
mod bench;
mod cards;
mod claims;
mod clear_archived;
mod drafts;
mod naming;
mod projects;
mod pull_requests;
mod schedules;
mod schema;
mod settling;
mod snapshots;
mod words;

use std::{collections::HashMap, path::PathBuf};

use icebow_proto::{
    Asker, Ci, CiState, Event, HandedFile, HostId, Item, Project, ProjectId, Seq, SessionState, SessionSummary, Task,
};
use rusqlite::params;

use super::{items::put, *};
use crate::{files::Worktree, projects::Folder};

fn said(text: &str) -> (u64, Item) {
    (1, Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() })
}

fn github_repo(repo: &str) -> icebow_proto::ForgeRemote {
    icebow_proto::ForgeRemote { repo: repo.into(), ..Default::default() }
}

fn reply(text: &str) -> (u64, Item) {
    (2, Item::Message { text: text.into(), turn: 1 })
}

fn fresh(name: &str) -> (PathBuf, Store) {
    let folder = std::env::temp_dir().join(format!("icebow-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let store = Store::open(&folder.join("state.sqlite")).unwrap();
    (folder, store)
}

fn begun(store: &mut Store, title: &str) -> SessionSummary {
    let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
    let Event::Session { session, .. } = store.start(title, "Starting", &[], taken, None).unwrap() else {
        panic!("a session that starts says so")
    };
    *session
}
