//! What goes along with a message being written, in the Line or in a reply in the Stage: the ways to
//! add it, what is added, and the files of another computer.

use icebow_ground::files;
use icebow_proto::BrowseSort;
use nsh_core::prelude::*;

use crate::{
    desk::{AttachKind, AttachTo, Desk},
    drafts::{DraftAttachment, RemoteAttachment},
    host::Host,
    timeline::{is_picture, is_video},
    ui::{Adding, Along, PickedRemoteFile, RemoteFilePicker, Shown, along_row, this_device_label},
};

pub(super) fn ways_to_add(host: Host) -> Vec<Adding> {
    let computer = host.elsewhere().then(|| host.computer_name());
    let local = this_device_label();
    ways_on(is_desktop(), host.elsewhere(), computer, local)
}

pub(super) fn ways_on(
    desktop: bool,
    elsewhere: bool,
    computer: Option<SharedString>,
    local_label: SharedString,
) -> Vec<Adding> {
    match (desktop, elsewhere) {
        (false, true) => {
            vec![Adding::Photos, Adding::DeviceFiles(local_label), Adding::Computer(computer.unwrap_or_default())]
        }
        (false, false) => vec![Adding::Photos, Adding::Files],
        (true, false) => vec![Adding::Files, Adding::Folder],
        (true, true) => vec![Adding::Computer(computer.unwrap_or_default()), Adding::DeviceFiles(local_label)],
    }
}

/// Does `way`, for a message to a session on `host`. What it finds is attached to `to`.
pub(super) fn add(desk: Desk, host: Host, to: AttachTo, way: Adding, remote_files_open: Signal<bool>) {
    match way {
        Adding::Photos => desk.choose_attachment(to, AttachKind::Photos),
        Adding::Computer(_) => {
            host.browse_files(None, false, BrowseSort::Recent);
            remote_files_open.set(true);
        }
        Adding::DeviceFiles(_) | Adding::Files => desk.choose_attachment(to, AttachKind::Files),
        Adding::Folder => desk.choose_attachment(to, AttachKind::Folder),
    }
}

fn along(thing: DraftAttachment) -> Along {
    let (key, name) = (thing.key().into(), thing.name());
    match thing {
        DraftAttachment::Local(file) => {
            let about = files::about(&file);
            if about.as_ref().is_some_and(|about| about.folder) {
                return Along::folder(key, name);
            }
            let bytes = about.as_ref().map(|about| about.bytes);
            let shown = if is_picture(&name) {
                Shown::Picture(about.map(|about| about.shown).unwrap_or_default().into())
            } else if is_video(&name) {
                Shown::Video
            } else {
                Shown::File
            };
            Along::file(key, name, bytes, shown)
        }
        DraftAttachment::Remote(remote) => {
            if remote.is_dir {
                return Along::remote_folder(key, name, &remote.host_name);
            }
            let shown = if is_video(&name) { Shown::Video } else { Shown::File };
            Along::remote_file(key, name, remote.bytes, &remote.host_name, shown)
        }
    }
}

/// What is attached, each to look at or take off.
pub(super) fn attached_row(
    host: impl Fn() -> Host + Copy + 'static,
    attached: impl Fn() -> Vec<DraftAttachment> + Copy + 'static,
    on_take_off: impl Fn(&str) + Copy + 'static,
) -> impl IntoElement {
    let all = move || attached().into_iter().map(along).collect::<Vec<_>>();
    let look = move |key: &SharedString| {
        let pictures: Vec<(SharedString, SharedString, SharedString)> = all()
            .into_iter()
            .filter_map(|thing| match thing.shown {
                Shown::Picture(src) => Some((thing.key, thing.name, src)),
                _ => None,
            })
            .collect();
        let first = pictures.iter().position(|(known, ..)| known == key).unwrap_or(0);
        let all = pictures.into_iter().map(|(_, name, src)| (name, src)).collect();
        host().show_pictures(all, first, None);
    };
    along_row(all, move |key: &SharedString| on_take_off(key), look)
}

/// The files of the computer `host` is, to attach without sending them there.
pub(super) fn remote_files(
    host: impl Fn() -> Host + Copy + 'static,
    open: Signal<bool>,
    on_attach: impl Fn(Vec<RemoteAttachment>) + Copy + 'static,
) -> impl IntoElement {
    RemoteFilePicker {
        host_name: move || host().computer_name(),
        now_ms: move || host().clock().now_ms(),
        connected: move || host().connected(),
        listing: move || host().file_listing(),
        on_browse: move |path, show_hidden, sort| host().browse_files(path, show_hidden, sort),
        on_attach: move |picked: Vec<PickedRemoteFile>| {
            let target = host();
            let (home, host_name) = (target.place().home().clone(), target.computer_name());
            let there = |item: PickedRemoteFile| RemoteAttachment {
                host: home.clone(),
                host_name: host_name.clone(),
                path: item.path,
                name: item.name,
                is_dir: item.is_dir,
                bytes: item.bytes,
            };
            on_attach(picked.into_iter().map(there).collect());
        },
        on_look: move |all, first| host().show_pictures(all, first, None),
        open,
    }
    .build()
}
