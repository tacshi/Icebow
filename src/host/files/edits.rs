//! Files being edited by hand. What was typed in one stays until it is written back or let go of,
//! also while another file is shown.

use icebow_proto::{FileDraft, FileWritten};

use super::*;

/// How long the host may take to read or write a file.
const SLOW: Duration = Duration::from_secs(20);

/// A file being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileEdit {
    pub language: SharedString,
    /// Whether what was typed is not what the file has.
    pub changed: bool,
    pub writing: bool,
    /// The version the file is at, when it was changed since it was read here.
    pub overtaken: Option<String>,
    /// Where it is, and the version it was read at.
    path: String,
    version: String,
}

type File = (SessionId, String);

/// Every file being edited, by its session and its path there.
#[derive(Clone, Copy)]
pub(in crate::host) struct FileEdits {
    all: Signal<HashMap<File, FileEdit>>,
    /// What each has as it was read, and as it is typed. No one redraws for these.
    texts: Stored<HashMap<File, (SharedString, SharedString)>>,
    /// Those being read to be edited.
    opening: Stored<HashSet<File>>,
}

impl FileEdits {
    pub(in crate::host) fn new() -> Self {
        Self { all: signal(HashMap::new()), texts: stored(HashMap::new()), opening: stored(HashSet::new()) }
    }

    /// Lets go of the drafts of sessions that are not to be kept.
    pub(in crate::host) fn retain(&self, keep: impl Fn(&SessionId) -> bool) {
        if self.all.with_untracked(|all| all.keys().any(|(session, _)| !keep(session))) {
            self.all.update(|all| all.retain(|(session, _), _| keep(session)));
            self.texts.with(|texts| texts.retain(|(session, _), _| keep(session)));
        }
    }

    fn change(&self, file: &File, change: impl FnOnce(&mut FileEdit)) {
        self.all.update(|all| {
            if let Some(draft) = all.get_mut(file) {
                change(draft);
            }
        });
    }
}

fn answered<T: serde::de::DeserializeOwned>(asker: &icebow_client::Asker, call: Call) -> Result<T, String> {
    serde_json::from_value(asker.ask(call, SLOW)?).map_err(|why| why.to_string())
}

impl Host {
    /// The draft of the file `open`, when it is being edited.
    pub(crate) fn draft(&self, open: &OpenedFile) -> Option<FileEdit> {
        self.file_edits.all.with(|all| all.get(&(open.session.clone(), open.path.clone())).cloned())
    }

    /// What is typed in the draft of `open`.
    pub(crate) fn draft_text(&self, open: &OpenedFile) -> SharedString {
        let file = (open.session.clone(), open.path.clone());
        self.file_edits.texts.with(|texts| texts.get(&file).map(|(_, typed)| typed.clone()).unwrap_or_default())
    }

    /// The text of `open` as it is shown: as typed while it is edited, else as it was read.
    pub(crate) fn text_shown(&self, open: &OpenedFile) -> SharedString {
        match untracked(|| self.draft(open)) {
            Some(_) => self.draft_text(open),
            None => open.loaded.as_ref().map(|loaded| loaded.text.clone().into()).unwrap_or_default(),
        }
    }

    /// Begins to edit `open`, as the file is now. One that is being edited already goes on.
    pub(crate) fn edit_file(&self, open: &OpenedFile) {
        let (host, asker, file) = (*self, self.asker(), (open.session.clone(), open.path.clone()));
        let is_edited = self.file_edits.all.with_untracked(|all| all.contains_key(&file));
        if is_edited || !self.file_edits.opening.with(|opening| opening.insert(file.clone())) {
            return;
        }
        // As it was found: the words of a link may lead to another file by the time it is written.
        let path = open.loaded.as_ref().map_or_else(|| file.1.clone(), |loaded| loaded.path.clone());
        let call = Call::EditFile { session: file.0.clone(), path: path.clone() };
        self.task(async move {
            let read = off_thread(move || answered::<FileDraft>(&asker, call)).await;
            host.file_edits.opening.with(|opening| opening.remove(&file));
            match read {
                Some(Ok(read)) => {
                    let text = SharedString::from(read.text);
                    host.file_edits.texts.with(|texts| texts.insert(file.clone(), (text.clone(), text)));
                    let draft = FileEdit {
                        language: read.language.into(),
                        changed: false,
                        writing: false,
                        overtaken: None,
                        path,
                        version: read.version,
                    };
                    host.file_edits.all.update(|all| drop(all.insert(file, draft)));
                }
                Some(Err(why)) => host.say(why),
                None => {}
            }
        });
    }

    /// Keeps what is typed in the draft of `open`.
    pub(crate) fn type_in_draft(&self, open: &OpenedFile, text: SharedString) {
        let file = (open.session.clone(), open.path.clone());
        let changed = self.file_edits.texts.with(|texts| {
            texts.get_mut(&file).is_some_and(|(read, typed)| {
                *typed = text;
                read != typed
            })
        });
        if self.file_edits.all.with_untracked(|all| all.get(&file).is_some_and(|draft| draft.changed != changed)) {
            self.file_edits.change(&file, |draft| draft.changed = changed);
        }
    }

    /// Writes the draft of `open` over its file. When the file was changed meanwhile it is left as it
    /// is, and the person chooses: `over_theirs` then writes over that too.
    pub(crate) fn write_draft(&self, open: &OpenedFile, over_theirs: bool) {
        let Some(draft) = untracked(|| self.draft(open)).filter(|draft| !draft.writing) else { return };
        let file = (open.session.clone(), open.path.clone());
        let version = draft.overtaken.filter(|_| over_theirs).unwrap_or(draft.version);
        let text = self.draft_text(open);
        let call = Call::WriteFile { session: file.0.clone(), path: draft.path, text: text.to_string(), version };
        self.file_edits.change(&file, |draft| draft.writing = true);
        let (host, asker) = (*self, self.asker());
        self.task(async move {
            let written = off_thread(move || answered::<FileWritten>(&asker, call)).await;
            let typed_on = host.file_edits.texts.with(|texts| {
                let Some((read, typed)) = texts.get_mut(&file) else { return false };
                if matches!(&written, Some(Ok(FileWritten { written: true, .. }))) {
                    *read = text;
                }
                read != typed
            });
            host.file_edits.change(&file, |draft| {
                draft.writing = false;
                match &written {
                    Some(Ok(FileWritten { written: true, version })) => {
                        (draft.version, draft.changed, draft.overtaken) = (version.clone(), typed_on, None);
                    }
                    Some(Ok(theirs)) => draft.overtaken = Some(theirs.version.clone()),
                    _ => {}
                }
            });
            if let Some(Err(why)) = written {
                host.say(why);
            }
        });
    }

    /// Lets go of the draft of `open`, and shows the file as it is now.
    pub(crate) fn drop_draft(&self, open: &OpenedFile) {
        let file = (open.session.clone(), open.path.clone());
        self.file_edits.all.update(|all| drop(all.remove(&file)));
        self.file_edits.texts.with(|texts| drop(texts.remove(&file)));
        if self.ask(Call::ReadFile { session: file.0, path: file.1 }) {
            self.read_file_in_flight.with(|n| *n = n.saturating_add(1));
        }
    }
}
