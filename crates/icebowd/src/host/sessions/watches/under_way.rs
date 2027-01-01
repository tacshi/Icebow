//! The background watches that are under way: what each is listed as, what it printed, and how it is
//! stopped. Each kind of watch says how it goes through its own `Watching`.

use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use icebow_proto::{SessionId, Task, TaskState};
use tokio::sync::oneshot;

use crate::agent::live;

const MAX_LOG_BYTES: usize = 512 * 1024;
const WAKE_TAIL_LINES: usize = 40;
const WAKE_TAIL_LINE_CHARS: usize = 400;
const KEPT_WATCHES: usize = 8;

static NEXT_WATCH_ID: AtomicU64 = AtomicU64::new(1);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// What a watch prints, which the person can open. A watch goes on without it when it cannot be kept.
struct Log {
    /// None when it could not be created. What is at its path is then another watch's: ids begin anew
    /// with each start of the host.
    kept: Option<(PathBuf, File)>,
    written: usize,
    /// The last lines, which are told however much came before them.
    last: VecDeque<String>,
}

impl Log {
    fn open(home: &Path, session: &SessionId, id: &str) -> Self {
        let plain = |c: char| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' };
        let session: String = session.0.chars().map(plain).collect();
        let folder = home.join("watches");
        let _ = std::fs::create_dir_all(&folder);
        let path = folder.join(format!("{session}-{id}.log"));
        let kept = File::create(&path).ok().map(|file| (path, file));
        Self { kept, written: 0, last: VecDeque::new() }
    }

    fn path(&self) -> Option<&Path> {
        self.kept.as_ref().map(|(path, _)| path.as_path())
    }

    fn add(&mut self, line: &str) {
        if self.last.len() == WAKE_TAIL_LINES {
            self.last.pop_front();
        }
        self.last.push_back(match line.char_indices().nth(WAKE_TAIL_LINE_CHARS) {
            Some((end, _)) => format!("{}\u{2026}", &line[..end]),
            None => line.to_owned(),
        });
        let Some((_, file)) = self.kept.as_mut().filter(|_| self.written + line.len() < MAX_LOG_BYTES) else { return };
        if writeln!(file, "{line}").is_ok() {
            let _ = file.flush();
            self.written += line.len() + 1;
        }
    }

    fn replace(&self, text: &str) {
        if let Some(path) = self.path() {
            let _ = std::fs::write(path, text);
        }
    }

    fn tail(&self) -> String {
        self.last.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }
}

/// How a watch is listed among the background tasks of its session.
pub(super) struct Listed {
    pub(super) name: String,
    pub(super) kind: &'static str,
    pub(super) says: String,
}

/// A watch that is under way, for what looks after it: all else hears of it through this alone.
pub(super) struct Watching {
    /// Gone once the host is.
    all: Weak<Mutex<BySession>>,
    session: SessionId,
    id: String,
    log: Log,
    changed: Box<dyn Fn(Option<String>) + Send + Sync>,
    stop: oneshot::Receiver<()>,
}

impl Watching {
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// Waits until it is stopped from outside, or the host is gone. It is over then, and has nothing
    /// more to say.
    pub(super) async fn stopped(&mut self) {
        let _ = (&mut self.stop).await;
    }

    /// Adds `line` to what it printed, of which only so much is kept.
    pub(super) fn print(&mut self, line: &str) {
        self.log.add(line);
    }

    /// Shows `text` in place of all it printed.
    pub(super) fn show(&self, text: &str) {
        self.log.replace(text);
    }

    /// The last lines it printed.
    pub(super) fn tail(&self) -> String {
        self.log.tail()
    }

    /// Shows how it goes.
    pub(super) fn says(&self, says: String) {
        if self.all.upgrade().is_some_and(|all| update_says(&all, &self.session, &self.id, says)) {
            (self.changed)(None);
        }
    }

    /// Ends it, with `news` for the session. Nothing comes of it when it was stopped first.
    pub(super) fn end(self, state: TaskState, says: String, news: Option<String>) {
        if self.all.upgrade().is_some_and(|all| finish(&all, &self.session, &self.id, state, says)) {
            (self.changed)(news);
        }
    }
}

type BySession = HashMap<SessionId, Vec<WatchEntry>>;

struct WatchEntry {
    task: Task,
    /// Its log, when that could be kept.
    output: Option<PathBuf>,
    cancel: Option<oneshot::Sender<()>>,
}

/// The watches of every session, under way and lately ended.
pub(in crate::host::sessions) struct SessionWatches {
    /// Where what they print is kept.
    home: PathBuf,
    by_session: Arc<Mutex<BySession>>,
}

fn lock(all: &Mutex<BySession>) -> MutexGuard<'_, BySession> {
    all.lock().unwrap_or_else(|e| e.into_inner())
}

impl SessionWatches {
    pub(in crate::host::sessions) fn kept_in(home: &Path) -> Self {
        Self { home: home.to_owned(), by_session: Arc::default() }
    }

    /// Lists a watch that begins now. `changed` is called each time what is listed of it has
    /// changed, with the news for its session once it has ended by itself.
    pub(super) fn begin(
        &self,
        session: &SessionId,
        Listed { name, kind, says }: Listed,
        changed: impl Fn(Option<String>) + Send + Sync + 'static,
    ) -> Watching {
        let id = format!("watch-{}", NEXT_WATCH_ID.fetch_add(1, Ordering::Relaxed));
        let log = Log::open(&self.home, session, &id);
        let (cancel, stop) = oneshot::channel();
        let task = Task {
            id: id.clone(),
            name,
            kind: kind.to_owned(),
            state: TaskState::Running,
            says,
            since_ms: now_ms(),
            ended_ms: 0,
            can_stop: true,
        };
        self.insert(session, WatchEntry { task, output: log.path().map(Path::to_owned), cancel: Some(cancel) });
        changed(None);
        let all = Arc::downgrade(&self.by_session);
        Watching { all, session: session.clone(), id, log, changed: Box::new(changed), stop }
    }

    pub(in crate::host::sessions) fn has_live(&self, session: &SessionId) -> bool {
        let map = lock(&self.by_session);
        map.get(session).is_some_and(|list| list.iter().any(|e| live(e.task.state)))
    }

    pub(in crate::host::sessions) fn tasks_for(&self, session: &SessionId) -> Vec<Task> {
        let map = lock(&self.by_session);
        map.get(session).map(|list| list.iter().map(|e| e.task.clone()).collect()).unwrap_or_default()
    }

    /// Where what a watch printed is kept, if it is; None for a task that is no watch.
    pub(in crate::host::sessions) fn output_path(&self, session: &SessionId, task_id: &str) -> Option<Option<PathBuf>> {
        let map = lock(&self.by_session);
        map.get(session)?.iter().find(|e| e.task.id == task_id).map(|e| e.output.clone())
    }

    fn insert(&self, session: &SessionId, entry: WatchEntry) {
        let mut map = lock(&self.by_session);
        let list = map.entry(session.clone()).or_default();
        list.retain(|existing| existing.task.id != entry.task.id);
        list.push(entry);
        trim_entries(list);
    }

    pub(in crate::host::sessions) fn stop_one(&self, session: &SessionId, task_id: &str) -> Option<Task> {
        let mut map = lock(&self.by_session);
        let list = map.get_mut(session)?;
        let entry = list.iter_mut().find(|e| e.task.id == task_id && live(e.task.state))?;
        let _ = entry.cancel.take()?.send(());
        entry.task.state = TaskState::Stopped;
        entry.task.says = "Stopped".to_owned();
        entry.task.ended_ms = now_ms();
        entry.task.can_stop = false;
        let stopped = entry.task.clone();
        trim_entries(list);
        Some(stopped)
    }

    pub(in crate::host::sessions) fn stop_all(&self, session: &SessionId) -> usize {
        let mut map = lock(&self.by_session);
        let Some(list) = map.get_mut(session) else {
            return 0;
        };
        let mut stopped = 0usize;
        for entry in list.iter_mut() {
            let was_live = live(entry.task.state);
            if let Some(cancel) = entry.cancel.take() {
                let _ = cancel.send(());
            }
            if was_live {
                entry.task.state = TaskState::Stopped;
                entry.task.says = "Stopped".to_owned();
                entry.task.ended_ms = now_ms();
                entry.task.can_stop = false;
                stopped += 1;
            }
        }
        trim_entries(list);
        stopped
    }
}

fn update_says(all: &Mutex<BySession>, session: &SessionId, id: &str, says: String) -> bool {
    let mut map = lock(all);
    let Some(entry) = map.get_mut(session).and_then(|list| list.iter_mut().find(|e| e.task.id == id)) else {
        return false;
    };
    if entry.task.says == says {
        return false;
    }
    entry.task.says = says;
    true
}

fn finish(all: &Mutex<BySession>, session: &SessionId, id: &str, state: TaskState, says: String) -> bool {
    let mut map = lock(all);
    let Some(list) = map.get_mut(session) else {
        return false;
    };
    let Some(entry) = list.iter_mut().find(|e| e.task.id == id) else {
        return false;
    };
    if !live(entry.task.state) {
        return false;
    }
    entry.task.state = state;
    entry.task.says = says;
    entry.task.ended_ms = now_ms();
    entry.task.can_stop = false;
    entry.cancel = None;
    trim_entries(list);
    true
}

fn trim_entries(list: &mut Vec<WatchEntry>) {
    list.sort_by_key(|e| (!live(e.task.state), std::cmp::Reverse(e.task.since_ms)));
    let live = list.iter().filter(|e| live(e.task.state)).count();
    list.truncate(live.max(KEPT_WATCHES));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_that_cannot_be_created_never_shows_what_an_earlier_watch_printed() {
        let home = std::env::temp_dir().join(format!("icebow-watch-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let session = SessionId("w-1".into());
        let mut earlier = Log::open(&home, &session, "watch-1");
        earlier.add("from before");
        assert_eq!(earlier.tail(), "from before");
        let path = earlier.path().unwrap().to_owned();
        drop(earlier);

        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut locked = writable.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&path, locked).unwrap();
        let mut later = Log::open(&home, &session, "watch-1");
        assert_eq!((later.tail().as_str(), later.path()), ("", None));
        later.add("from now");
        assert_eq!(later.tail(), "from now", "what it printed itself is told all the same");
        std::fs::set_permissions(&path, writable).unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_last_lines_are_the_last_however_much_was_printed() {
        let home = std::env::temp_dir().join(format!("icebow-watch-tail-{}", std::process::id()));
        let mut log = Log::open(&home, &SessionId("w-1".into()), "watch-1");
        for n in 0..60_000 {
            log.add(&format!("line {n} of many"));
        }
        log.add("FAILED: last");
        let tail = log.tail();
        assert!(tail.ends_with("line 59999 of many\nFAILED: last"), "{tail}");
        assert_eq!(tail.lines().count(), WAKE_TAIL_LINES);
        log.add(&"\u{e9}".repeat(1024 * 1024));
        assert!(log.tail().len() < 64 * 1024, "one endless line is cut");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn session_watches_track_and_stop_tasks_cleanly() {
        let watches = SessionWatches::kept_in(&std::env::temp_dir());
        let sid = SessionId("w-opencode".into());
        let (tx, mut rx) = oneshot::channel();
        watches.insert(
            &sid,
            WatchEntry {
                task: Task {
                    id: "watch-1".into(),
                    name: "Release v2026.12.1".into(),
                    kind: "monitor".into(),
                    state: TaskState::Running,
                    says: "in progress".into(),
                    since_ms: 100,
                    ended_ms: 0,
                    can_stop: true,
                },
                output: Some(PathBuf::from("/tmp/watch-1.log")),
                cancel: Some(tx),
            },
        );
        assert_eq!(watches.tasks_for(&sid).len(), 1);
        assert_eq!(watches.output_path(&sid, "watch-1"), Some(Some(PathBuf::from("/tmp/watch-1.log"))));
        assert_eq!(watches.stop_one(&sid, "watch-1").unwrap().state, TaskState::Stopped);
        assert!(watches.stop_one(&sid, "watch-1").is_none());
        assert!(rx.try_recv().is_ok(), "cancel channel fires on stop");
        let after = watches.tasks_for(&sid);
        assert_eq!(after[0].state, TaskState::Stopped);
        assert!(!after[0].can_stop);
    }
}
