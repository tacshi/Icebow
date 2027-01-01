//! Files of a page in a browser: what is kept is text in the browser's storage, and what is held is in
//! the page's memory until it closes.

use std::{
    cell::RefCell,
    collections::HashMap,
    io::{Error, ErrorKind, Result},
    path::{Path, PathBuf},
};

use js_sys::{Array, Promise, Uint8Array};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, HtmlAnchorElement, HtmlInputElement, Storage, Url};

use super::{About, Lasts};

/// What is held at a path, and the address the browser shows it from once it was asked for.
struct Held {
    data: Box<[u8]>,
    address: Option<String>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(address) = &self.address {
            let _ = Url::revoke_object_url(address);
        }
    }
}

thread_local! {
    static HELD: RefCell<HashMap<PathBuf, Held>> = RefCell::default();
}

fn storage() -> Option<Storage> {
    web_sys::window()?.local_storage().ok()?
}

fn named(path: &Path) -> String {
    format!("icebow.file:{}", path.display())
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    if let Some(data) = HELD.with(|held| held.borrow().get(path).map(|held| held.data.to_vec())) {
        return Ok(data);
    }
    let kept = storage().and_then(|storage| storage.get_item(&named(path)).ok()?);
    kept.map(String::into_bytes).ok_or_else(|| Error::from(ErrorKind::NotFound))
}

/// Keeps `data` at `path`: in the browser's storage for as long as it keeps that of this site, or in
/// the page's memory.
pub fn keep(path: &Path, data: &[u8], lasts: Lasts) -> Result<()> {
    if lasts == Lasts::ForNow {
        HELD.with(|held| held.borrow_mut().insert(path.to_owned(), Held { data: data.into(), address: None }));
        if let Some(storage) = storage() {
            let _ = storage.remove_item(&named(path));
        }
        return Ok(());
    }
    let text = std::str::from_utf8(data).map_err(|_| Error::from(ErrorKind::InvalidData))?;
    let storage = storage().ok_or_else(|| Error::from(ErrorKind::Unsupported))?;
    storage.set_item(&named(path), text).map_err(|_| Error::from(ErrorKind::StorageFull))?;
    HELD.with(|held| {
        held.borrow_mut().remove(path);
    });
    Ok(())
}

/// Lets go of the file at `path`, or of all there is in the folder there.
pub fn forget(path: &Path) {
    HELD.with(|held| held.borrow_mut().retain(|file, _| !file.starts_with(path)));
    let Some(storage) = storage() else { return };
    let (file, folder) = (named(path), format!("{}/", named(path)));
    let count = storage.length().unwrap_or(0);
    // Named first, as taking one away moves those after it.
    let kept = (0..count).filter_map(|nth| storage.key(nth).ok()?);
    let gone = kept.filter(|name| *name == file || name.starts_with(&folder)).collect::<Vec<_>>();
    for name in gone {
        let _ = storage.remove_item(&name);
    }
}

/// Lets go of what is held at each of `paths`, which the host has now: a page has only so much memory.
pub fn handed_over<'a>(paths: impl IntoIterator<Item = &'a Path>) {
    HELD.with(|held| {
        let mut held = held.borrow_mut();
        for path in paths {
            held.remove(path);
        }
    });
}

/// What there is to say of the file held at `path`, with the address the browser shows it from.
pub fn about(path: &Path) -> Option<About> {
    if let Some(found) = HELD.with(|held| {
        let mut held = held.borrow_mut();
        let held = held.get_mut(path)?;
        if held.address.is_none() {
            let parts = Array::of1(&Uint8Array::from(&*held.data));
            held.address =
                Blob::new_with_u8_array_sequence(&parts).and_then(|file| Url::create_object_url_with_blob(&file)).ok();
        }
        let shown = held.address.clone().unwrap_or_default();
        Some(About { folder: false, bytes: held.data.len() as u64, shown })
    }) {
        return Some(found);
    }
    let kept = storage().and_then(|storage| storage.get_item(&named(path)).ok()?)?;
    Some(About { folder: false, bytes: kept.len() as u64, shown: String::new() })
}

fn element<T: JsCast>(kind: &str) -> Option<T> {
    web_sys::window()?.document()?.create_element(kind).ok()?.dyn_into().ok()
}

/// Asks the person for files of `kinds`, as an `accept` attribute names them, and gives each by its
/// name and what is in it: none when they chose none.
pub async fn choose(kinds: &str) -> Vec<(String, Vec<u8>)> {
    let Some(input) = element::<HtmlInputElement>("input") else { return Vec::new() };
    input.set_type("file");
    input.set_multiple(true);
    input.set_accept(kinds);
    let done = Promise::new(&mut |done, _| {
        let _ = input.add_event_listener_with_callback("change", &done);
        let _ = input.add_event_listener_with_callback("cancel", &done);
        input.click();
    });
    let _ = JsFuture::from(done).await;
    let mut chosen = Vec::new();
    let files = input.files();
    for nth in 0..files.as_ref().map_or(0, |files| files.length()) {
        let Some(file) = files.as_ref().and_then(|files| files.get(nth)) else { continue };
        // A file that went away meanwhile cannot be read.
        if let Ok(data) = JsFuture::from(file.array_buffer()).await {
            chosen.push((file.name(), Uint8Array::new(&data).to_vec()));
        }
    }
    chosen
}

/// Has the browser save what is at `address` as `name`.
pub fn download(address: &str, name: &str) {
    let Some(link) = element::<HtmlAnchorElement>("a") else { return };
    link.set_href(address);
    link.set_download(name);
    link.click();
}
