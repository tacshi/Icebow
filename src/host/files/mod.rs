//! The files of a session, as this device lists, shows, saves and edits them.

use super::*;

pub(super) mod edits;
pub(super) mod pictures;
pub(super) mod tree;

impl Host {
    pub(crate) fn open_files(&self, session: &SessionId, attached: bool) {
        let open = Files { session: session.clone(), from: None, files: Vec::new(), attached };
        let asks = open.asks();
        self.files.set(Some(open));
        if !self.ask(asks) {
            self.files.set(None);
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn files(&self) -> Option<Files> {
        self.files.get()
    }

    pub(crate) fn close_files(&self) {
        self.files.set(None);
    }

    fn saved_key(&self, name: &str) -> Option<(SessionId, bool, String)> {
        self.files.with_untracked(|files| {
            files.as_ref().map(|files| (files.session.clone(), files.attached, name.to_owned()))
        })
    }

    pub(crate) fn saved(&self, name: &str) -> Option<Saved> {
        let key = self.saved_key(name)?;
        self.saved.with(|saved| saved.get(&key).cloned())
    }

    fn open_files_entry(&self) -> Option<(SessionId, bool, String)> {
        self.files.with_untracked(|files| {
            files.as_ref().and_then(|files| Some((files.session.clone(), files.attached, files.from.clone()?)))
        })
    }

    fn saved_outcome(called: &str, fetched: Option<Result<PathBuf, String>>) -> (Saved, Option<PathBuf>, String) {
        match fetched {
            Some(Ok(place)) => {
                let says = tr_args_string(
                    "app.host.saved_file_to_folder",
                    &[("file", &called), ("folder", &folder_name(&place))],
                );
                (Saved::At(place.clone()), Some(place), says)
            }
            Some(Err(why)) => (Saved::Failed, None, why),
            None => (Saved::Failed, None, tr_args_string("app.host.name_could_not_be_saved", &[("name", &called)])),
        }
    }

    pub(crate) fn save(&self, name: &str) {
        let Some((session, attached, from)) = self.open_files_entry() else {
            return;
        };
        let key = (session, attached, name.to_owned());
        let (host, name) = (*self, name.to_owned());
        let folder = downloads();
        self.saved.update(|saved| drop(saved.insert(key.clone(), Saved::Saving)));
        self.task(async move {
            let (asked, called) = (from, name.clone());
            let fetched = off_thread(move || icebow_client::save(&asked, &called, &folder)).await;
            let short = name.rsplit('/').next().unwrap_or(&name);
            let (now, share_place, says) = Self::saved_outcome(short, fetched);
            if cfg!(any(target_os = "ios", target_os = "android"))
                && let Some(place) = &share_place
            {
                let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
            }
            host.saved.update(|saved| drop(saved.insert(key, now)));
            host.say(says);
        });
    }

    pub(crate) fn show_saved(&self, name: &str) {
        let Some(Saved::At(place)) = self.saved(name) else { return };
        if cfg!(any(target_os = "ios", target_os = "android")) {
            self.task(async move {
                let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
            });
        } else {
            drop(reveal_path(place));
        }
    }

    pub(crate) fn open_saved(&self, name: &str) {
        let Some(Saved::At(place)) = self.saved(name) else { return };
        if is_desktop() && is_safe_os_open(&place) {
            drop(open_path(place));
        } else {
            self.show_saved(name);
        }
    }

    /// Opens `path`, a file the words of `session` name, in the editor this computer opens things in.
    pub(crate) fn open_file(&self, session: &SessionId, path: &str) {
        if !self.ask(Call::OpenFile { session: session.clone(), path: path.to_owned() }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }
}
