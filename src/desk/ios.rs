use crate::i18n::{tr_args_string, tr_string};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use block2::RcBlock;
use nsh_core::{element::run_on_main_thread, picker::PickRequest, platform::Appearance, prelude::timer};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_ui_kit::{UIUserInterfaceStyle, UIViewController};
use tokio::sync::oneshot;

use super::composer::{finish_staged, fresh_slot, now_nanos, picked_name};

#[link(name = "PhotosUI", kind = "framework")]
unsafe extern "C" {}

const MAX_BUSY: u32 = 60;
const PREPARED_IMAGE_MOST: u64 = 64 << 20;

type Outcome = Result<Option<Vec<PathBuf>>, String>;

thread_local! {
    static SHOWN: RefCell<Vec<Retained<GalleryDelegate>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) struct GalleryIvars {
    folder: PathBuf,
    taken: Vec<String>,
    reply: RefCell<Option<oneshot::Sender<Outcome>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IcebowGalleryDelegate"]
    #[ivars = GalleryIvars]
    pub(crate) struct GalleryDelegate;

    unsafe impl NSObjectProtocol for GalleryDelegate {}

    impl GalleryDelegate {
        #[unsafe(method(picker:didFinishPicking:))]
        fn did_finish(&self, picker: &UIViewController, results: &NSArray<AnyObject>) {
            picker.dismissViewControllerAnimated_completion(true, None);
            let ivars = self.ivars();
            if let Some(reply) = ivars.reply.borrow_mut().take() {
                read_results(ivars.folder.clone(), ivars.taken.clone(), results, reply);
            }
            self.forget();
        }

        #[unsafe(method(presentationControllerDidDismiss:))]
        fn did_dismiss(&self, _controller: &AnyObject) {
            if let Some(reply) = self.ivars().reply.borrow_mut().take() {
                let _ = reply.send(Ok(None));
            }
            self.forget();
        }
    }
);

impl GalleryDelegate {
    fn forget(&self) {
        let this: *const Self = self;
        SHOWN.with_borrow_mut(|shown| shown.retain(|d| !std::ptr::eq(&**d, this)));
    }
}

pub(super) async fn choose(folder: PathBuf, taken: Vec<String>, look: Appearance) -> Outcome {
    let (tx, rx) = oneshot::channel();
    let mut state = Some((folder, taken, tx));
    for _ in 0..MAX_BUSY {
        let mut next = state.take();
        let step = run_on_main_thread(move || {
            let (folder, taken, tx) = next.take()?;
            let Some(mtm) = MainThreadMarker::new() else {
                return Some((folder, taken, tx));
            };
            let Some(top) = nsh_platform_ios::presenting_controller(mtm) else {
                return Some((folder, taken, tx));
            };
            if top.presentedViewController().is_some() || top.isBeingDismissed() || top.isBeingPresented() {
                return Some((folder, taken, tx));
            }
            if let Err(why) = present(mtm, &top, folder, taken, look, tx) {
                log::warn!("gallery picker: {why}");
            }
            None
        })
        .await;
        match step {
            Ok(None) => return rx.await.unwrap_or(Ok(None)),
            Ok(Some(retry)) => {
                state = Some(retry);
                timer(Duration::from_millis(30)).await;
            }
            Err(why) => {
                return Err(tr_args_string("app.desk_composer.the_photo_library_could_not_open_why", &[("why", &why)]));
            }
        }
    }
    Err(tr_string("app.desk_ios.the_photo_library_could_not_open"))
}

fn present(
    mtm: MainThreadMarker,
    top: &UIViewController,
    folder: PathBuf,
    taken: Vec<String>,
    look: Appearance,
    reply: oneshot::Sender<Outcome>,
) -> Result<(), String> {
    let (Some(config_class), Some(filter_class), Some(picker_class)) = (
        AnyClass::get(c"PHPickerConfiguration"),
        AnyClass::get(c"PHPickerFilter"),
        AnyClass::get(c"PHPickerViewController"),
    ) else {
        let _ = reply.send(Err(tr_string("app.desk_ios.the_photo_library_is_not_available_on_th")));
        return Err("PhotosUI classes missing".to_owned());
    };
    // SAFETY: PhotosUI's documented API (iOS 14+), sent on the main thread.
    unsafe {
        let config: Retained<AnyObject> = msg_send![config_class, new];
        let _: () = msg_send![&config, setSelectionLimit: 0isize];
        let images: Retained<AnyObject> = msg_send![filter_class, imagesFilter];
        let videos: Retained<AnyObject> = msg_send![filter_class, videosFilter];
        let subfilters = NSArray::from_retained_slice(&[images, videos]);
        let filter: Retained<AnyObject> = msg_send![filter_class, anyFilterMatchingSubfilters: &*subfilters];
        let _: () = msg_send![&config, setFilter: &*filter];
        // PHPickerConfigurationAssetRepresentationModeCurrent (1): hands videos over as they are
        // instead of re-encoding them first; HEIC photos are converted to upright JPEGs by
        // `nsh_platform_ios::prepare_image`.
        let _: () = msg_send![&config, setPreferredAssetRepresentationMode: 1isize];
        let ordered: Bool = msg_send![&config, respondsToSelector: objc2::sel!(setSelection:)];
        if ordered.as_bool() {
            let _: () = msg_send![&config, setSelection: 1isize];
        }
        let alloc: Allocated<AnyObject> = msg_send![picker_class, alloc];
        let picker: Option<Retained<AnyObject>> = msg_send![alloc, initWithConfiguration: &*config];
        let Some(picker) = picker else {
            let _ = reply.send(Err(tr_string("app.desk_ios.the_photo_library_could_not_open")));
            return Err("initWithConfiguration returned nil".to_owned());
        };
        let picker: Retained<UIViewController> = Retained::cast_unchecked(picker);
        let delegate =
            GalleryDelegate::alloc(mtm).set_ivars(GalleryIvars { folder, taken, reply: RefCell::new(Some(reply)) });
        let delegate: Retained<GalleryDelegate> = msg_send![super(delegate), init];
        let _: () = msg_send![&picker, setDelegate: &*delegate];
        let style = match look {
            Appearance::System => UIUserInterfaceStyle::Unspecified,
            Appearance::Light => UIUserInterfaceStyle::Light,
            Appearance::Dark => UIUserInterfaceStyle::Dark,
        };
        picker.setOverrideUserInterfaceStyle(style);
        if let Some(sheet) = picker.presentationController() {
            let _: () = msg_send![&sheet, setDelegate: &*delegate];
        }
        let picker_check = picker.clone();
        let delegate_check = delegate.clone();
        SHOWN.with_borrow_mut(|shown| shown.push(delegate));
        // `PHPickerViewController` delays presentation asynchronously while its out-of-process
        // remote view controller connects, so `presentingViewController` and `isBeingPresented`
        // are still unset when `presentViewController` returns synchronously. Only check whether
        // presentation actually succeeded once the completion block runs; forgetting the delegate
        // early drops the last strong reference after `on_presented` finishes and leaves
        // `picker.delegate` nil, making the picker's Cancel and Add buttons unresponsive.
        let on_presented = RcBlock::new(move || {
            if picker_check.presentingViewController().is_none() {
                if let Some(reply) = delegate_check.ivars().reply.borrow_mut().take() {
                    let _ = reply.send(Ok(None));
                }
                delegate_check.forget();
            }
        });
        top.presentViewController_animated_completion(&picker, true, Some(&on_presented));
    }
    Ok(())
}

struct Reading {
    items: Vec<Option<(PathBuf, String)>>,
    error: Option<String>,
    left: usize,
    taken: Vec<String>,
    reply: Option<oneshot::Sender<Outcome>>,
}

fn read_results(folder: PathBuf, taken: Vec<String>, results: &NSArray<AnyObject>, reply: oneshot::Sender<Outcome>) {
    let count = results.count();
    if count == 0 {
        let _ = reply.send(Ok(None));
        return;
    }
    let stamp = now_nanos();
    let reading =
        Arc::new(Mutex::new(Reading { items: vec![None; count], error: None, left: count, taken, reply: Some(reply) }));
    let movie = NSString::from_str("public.movie");
    let image = NSString::from_str("public.image");
    let item = NSString::from_str("public.item");
    for (index, result) in results.iter().enumerate() {
        // SAFETY: PHPickerResult's documented properties (iOS 14+).
        let provider: Retained<AnyObject> = unsafe { msg_send![&result, itemProvider] };
        let suggested: Option<Retained<NSString>> = unsafe { msg_send![&provider, suggestedName] };
        let suggested = suggested.map(|name| name.to_string()).unwrap_or_default();
        let (is_movie, is_image) = unsafe {
            let is_movie: Bool = msg_send![&provider, hasItemConformingToTypeIdentifier: &*movie];
            let is_image: Bool = msg_send![&provider, hasItemConformingToTypeIdentifier: &*image];
            (is_movie.as_bool(), is_image.as_bool())
        };
        let kind = if is_movie {
            &*movie
        } else if is_image {
            &*image
        } else {
            &*item
        };
        let folder = folder.clone();
        let reading = Arc::clone(&reading);
        let done = Mutex::new(Some(move |saved: Result<(PathBuf, String), String>| {
            let mut state = reading.lock().unwrap_or_else(|e| e.into_inner());
            match saved {
                Ok(entry) => state.items[index] = Some(entry),
                Err(why) if state.error.is_none() => state.error = Some(why),
                Err(_) => {}
            }
            state.left -= 1;
            if state.left == 0
                && let Some(reply) = state.reply.take()
            {
                let staged: Vec<_> = state.items.drain(..).flatten().collect();
                if staged.is_empty() {
                    let why = state
                        .error
                        .take()
                        .unwrap_or_else(|| tr_string("app.desk_ios.what_was_chosen_could_not_be_read_from_p"));
                    let _ = reply.send(Err(why));
                } else {
                    let taken = std::mem::take(&mut state.taken);
                    let _ = reply.send(finish_staged(staged, taken).map(Some));
                }
            }
        }));
        let handler = RcBlock::new(move |url: *mut NSURL, error: *mut NSError| {
            // SAFETY: `url` and `error` are valid until this completion block returns.
            let (url, error) = unsafe { (url.as_ref(), error.as_ref()) };
            let saved = stage_one(&folder, stamp, index, &suggested, is_image && !is_movie, url, error);
            if let Some(done) = done.lock().unwrap_or_else(|e| e.into_inner()).take() {
                done(saved);
            }
        });
        // SAFETY: NSItemProvider's documented API; the completion block runs once on the provider's
        // background queue before the temporary file at `url` is removed.
        let _: Option<Retained<AnyObject>> = unsafe {
            msg_send![&provider, loadFileRepresentationForTypeIdentifier: kind, completionHandler: &*handler]
        };
    }
}

fn stage_one(
    folder: &Path,
    stamp: u128,
    index: usize,
    suggested: &str,
    prepare_as_image: bool,
    url: Option<&NSURL>,
    error: Option<&NSError>,
) -> Result<(PathBuf, String), String> {
    let Some(path) = url.and_then(|url| url.path()).map(|path| path.to_string()) else {
        let detail = error.map(|err| err.localizedDescription().to_string());
        return Err(match detail {
            Some(detail) if !detail.is_empty() => {
                tr_args_string("app.desk_ios.what_was_chosen_could_not_be_read_detail", &[("detail", &detail)])
            }
            _ => tr_string("app.desk_ios.what_was_chosen_could_not_be_read_from_p"),
        });
    };
    let fallback = if prepare_as_image { "Photo" } else { "Video" };
    let raw_name = picked_name(suggested, &path, fallback);
    let mut count = index;
    let slot = fresh_slot(folder, stamp, &mut count, &raw_name)?;
    let temp = slot.join(".picked");
    let src = Path::new(&path);
    if prepare_as_image
        && std::fs::metadata(src).is_ok_and(|meta| meta.len() <= PREPARED_IMAGE_MOST)
        && let Ok(bytes) = std::fs::read(src)
        && let Some(prepared) = nsh_platform_ios::prepare_image(bytes, &raw_name, &PickRequest::new(true, 0))
    {
        if let Err(why) = std::fs::write(&temp, prepared.data.bytes()) {
            let _ = std::fs::remove_dir_all(&slot);
            return Err(tr_args_string(
                "app.desk_composer.name_could_not_be_kept_to_attach_it_why",
                &[("name", &prepared.name), ("why", &why)],
            ));
        }
        return Ok((slot, prepared.name));
    }
    if let Err(why) = std::fs::copy(src, &temp) {
        let _ = std::fs::remove_dir_all(&slot);
        return Err(tr_args_string(
            "app.desk_composer.name_could_not_be_kept_to_attach_it_why",
            &[("name", &raw_name), ("why", &why)],
        ));
    }
    Ok((slot, raw_name))
}
