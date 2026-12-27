//! The new-session draft on disk (`<app folder>/new_session_draft.json`): its words, quotes, and what
//! is attached. A session's own draft is kept by its host.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use icebow_proto::Quote;
use nsh_core::{element::Owner, prelude::*};
use serde::{Deserialize, Serialize};

use super::{DraftAttachment, Drafts, RemoteAttachment, Unsent};

const FILE: &str = "new_session_draft.json";
const DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    words: String,
    quotes: Vec<(String, String)>,
    attached: Vec<Attached>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Attached {
    Local(PathBuf),
    Remote { host: PathBuf, host_name: String, path: String, name: String, is_dir: bool, bytes: Option<u64> },
}

impl Kept {
    fn of(unsent: Unsent) -> Self {
        let attached = unsent.attached.into_iter().map(|item| match item {
            DraftAttachment::Local(path) => Attached::Local(path),
            DraftAttachment::Remote(RemoteAttachment { host, host_name, path, name, is_dir, bytes }) => {
                Attached::Remote { host, host_name: host_name.to_string(), path, name: name.to_string(), is_dir, bytes }
            }
        });
        Self {
            words: unsent.draft,
            quotes: unsent.quotes.into_iter().map(|quote| (quote.words, quote.reply)).collect(),
            attached: attached.collect(),
        }
    }

    fn unsent(self) -> Unsent {
        let attached = self.attached.into_iter().filter_map(|item| match item {
            // A file removed since cannot be sent.
            Attached::Local(path) => path.exists().then_some(DraftAttachment::Local(path)),
            Attached::Remote { host, host_name, path, name, is_dir, bytes } => {
                let (host_name, name) = (host_name.into(), name.into());
                Some(DraftAttachment::Remote(RemoteAttachment { host, host_name, path, name, is_dir, bytes }))
            }
        });
        Unsent {
            draft: self.words,
            quotes: self.quotes.into_iter().map(|(words, reply)| Quote { words, reply }).collect(),
            attached: attached.collect(),
            ..Unsent::default()
        }
    }
}

fn read(folder: &Path) -> Unsent {
    let kept = std::fs::read(folder.join(FILE)).ok().and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
    kept.unwrap_or_default().unsent()
}

fn write(folder: &Path, unsent: Unsent) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    let target = folder.join(FILE);
    if unsent == Unsent::default() {
        let _ = std::fs::remove_file(target);
        return;
    }
    let Ok(bytes) = serde_json::to_vec(&Kept::of(unsent)) else { return };
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let unfinished = folder.join(format!("{FILE}.tmp.{}.{seq}", std::process::id()));
    if std::fs::write(&unfinished, bytes).is_ok() {
        if std::fs::rename(&unfinished, target).is_err() {
            let _ = std::fs::remove_file(&unfinished);
        }
    } else {
        let _ = std::fs::remove_file(&unfinished);
    }
}

/// The draft's file, written from more than one thread: what is kept is always the newest draft, in
/// whatever order the writes come.
struct Shelf {
    folder: PathBuf,
    newest: Mutex<u64>,
}

impl Shelf {
    fn new(folder: PathBuf) -> Self {
        Self { folder, newest: Mutex::new(0) }
    }

    /// Keeps `unsent`, the draft as it was at `turn`, unless a later one is kept already.
    fn put(&self, turn: u64, unsent: Unsent) {
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        if turn >= *newest {
            *newest = turn;
            write(&self.folder, unsent);
        }
    }
}

/// Puts back the new-session draft kept in `folder`, then keeps it there as it changes. Called
/// before any Line is shown.
///
/// Words are kept once the typing rests. A draft sent or emptied is taken off the disk at once:
/// closing the app right after sending would bring back what was sent.
pub(crate) fn keep(drafts: Drafts, folder: PathBuf, owner: Owner) {
    drafts.restore_new_session(read(&folder));
    let shelf = Arc::new(Shelf::new(folder));
    let written = stored(untracked(|| drafts.new_session()));
    let latest = stored(0_u64);
    effect(move || {
        let now = drafts.new_session();
        let turn = latest.with(|turn| {
            *turn += 1;
            *turn
        });
        if now == Unsent::default() {
            if written.replace(now.clone()) != now {
                shelf.put(turn, now);
            }
            return;
        }
        let shelf = shelf.clone();
        owner.run(move || {
            drop(spawn(async move {
                timer(DEBOUNCE).await;
                if latest.get() != turn {
                    return;
                }
                let now = untracked(|| drafts.new_session());
                if written.replace(now.clone()) != now {
                    let _ = std::thread::Builder::new()
                        .name("icebow-draft-write".into())
                        .spawn(move || shelf.put(turn, now));
                }
            }));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_comes_back_without_the_files_removed_since() {
        let folder = std::env::temp_dir().join(format!("icebow-kept-draft-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let here = folder.join("here.txt");
        std::fs::write(&here, "x").unwrap();
        let remote = DraftAttachment::Remote(RemoteAttachment {
            host: "peer".into(),
            host_name: "Mac".into(),
            path: "/w/a.txt".into(),
            name: "a.txt".into(),
            is_dir: false,
            bytes: Some(3),
        });
        let draft = Unsent {
            draft: "Fix the tide".into(),
            quotes: vec![Quote { words: "said".into(), reply: "why?".into() }],
            attached: vec![
                DraftAttachment::Local(here.clone()),
                DraftAttachment::Local(folder.join("gone")),
                remote.clone(),
            ],
            ..Unsent::default()
        };
        write(&folder, draft.clone());
        assert_eq!(read(&folder), Unsent { attached: vec![DraftAttachment::Local(here), remote], ..draft });

        write(&folder, Unsent::default());
        assert!(!folder.join(FILE).exists());
        assert_eq!(read(&folder), Unsent::default());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_draft_sent_stays_gone_when_an_earlier_write_of_it_comes_late() {
        let folder = std::env::temp_dir().join(format!("icebow-sent-draft-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let typed = Unsent { draft: "Fix the tide".into(), ..Unsent::default() };
        let shelf = Shelf::new(folder.clone());
        shelf.put(2, Unsent::default());
        shelf.put(1, typed.clone());
        assert_eq!(read(&folder), Unsent::default());
        shelf.put(3, typed.clone());
        assert_eq!(read(&folder), typed);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
