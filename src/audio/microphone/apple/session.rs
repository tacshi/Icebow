//! The audio session an iPhone or iPad records in, which other apps' sound goes silent for.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSError, NSString};

use super::{Changes, NONE_HERE, NOT_OPENED};
use crate::audio::{Trouble, apple::said_by};

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVAudioSessionCategoryRecord: *const AnyObject;
    static AVAudioSessionModeDefault: *const AnyObject;
    static AVAudioSessionRouteChangeNotification: *const AnyObject;
    static AVAudioSessionInterruptionNotification: *const AnyObject;
    static AVAudioSessionInterruptionTypeKey: *const AnyObject;
}

// `AVAudioSessionCategoryOptions`
const ALLOW_BLUETOOTH_HFP: usize = 0x4;
// `AVAudioSessionSetActiveOptions`
const NOTIFY_OTHERS: usize = 1;

// `AVAudioSessionInterruptionType`
const BEGAN: usize = 1;

/// The session while it is for recording, until this is dropped.
pub(super) struct Session {
    session: Retained<AnyObject>,
    interrupted: Arc<AtomicBool>,
}

impl Session {
    /// Has it record, and tells `changes` of another microphone taking over, or a call coming in.
    pub(super) fn begin(changes: &mut Changes) -> Result<Self, Trouble> {
        let session: Option<Retained<AnyObject>> =
            AnyClass::get(c"AVAudioSession").and_then(|session| unsafe { msg_send![session, sharedInstance] });
        let session = session.ok_or(NOT_OPENED)?;
        let mut error: *mut NSError = std::ptr::null_mut();
        let set: Bool = unsafe {
            msg_send![
                &*session,
                setCategory: AVAudioSessionCategoryRecord,
                mode: AVAudioSessionModeDefault,
                options: ALLOW_BLUETOOTH_HFP,
                error: &mut error
            ]
        };
        if !set.as_bool() {
            return Err(Trouble::said_or(said_by(error), "app.dictation.microphone_not_opened"));
        }
        let session = Self { session, interrupted: Arc::default() };
        session.activate()?;
        let available: Bool = unsafe { msg_send![&*session.session, isInputAvailable] };
        if !available.as_bool() {
            return Err(NONE_HERE);
        }
        let interrupted = Arc::clone(&session.interrupted);
        unsafe {
            changes.watch(AVAudioSessionRouteChangeNotification, &session.session, |_| {});
            changes.watch(AVAudioSessionInterruptionNotification, &session.session, move |interruption| {
                interrupted.store(begins(interruption), Ordering::Release);
            });
        }
        Ok(session)
    }

    /// Whether a call or another app has the microphone now.
    pub(super) fn is_interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Acquire)
    }

    /// Takes it back, as after a call.
    pub(super) fn activate_again(&self) {
        if let Err(why) = self.activate() {
            log::warn!("the audio session is not to be had: {why:?}");
        }
    }

    fn activate(&self) -> Result<(), Trouble> {
        let mut error: *mut NSError = std::ptr::null_mut();
        let active: Bool =
            unsafe { msg_send![&*self.session, setActive: Bool::YES, withOptions: 0_usize, error: &mut error] };
        if !active.as_bool() {
            return Err(Trouble::said_or(said_by(error), "app.dictation.microphone_not_opened"));
        }
        log::info!("recording from {}", self.inputs());
        Ok(())
    }

    /// The kinds of microphone it records from, for the log.
    fn inputs(&self) -> String {
        let kinds = unsafe {
            let route: Option<Retained<AnyObject>> = msg_send![&*self.session, currentRoute];
            let inputs: Option<Retained<AnyObject>> = route.and_then(|route| msg_send![&*route, inputs]);
            let kinds: Option<Retained<AnyObject>> =
                inputs.and_then(|inputs| msg_send![&*inputs, valueForKey: &*NSString::from_str("portType")]);
            let listed: Option<Retained<NSString>> =
                kinds.and_then(|kinds| msg_send![&*kinds, componentsJoinedByString: &*NSString::from_str(", ")]);
            listed
        };
        kinds.map_or_else(|| "nothing".to_owned(), |kinds| kinds.to_string())
    }
}

/// Whether an interruption is told of as it begins, and not as it ends.
fn begins(interruption: &AnyObject) -> bool {
    unsafe {
        let about: Option<Retained<AnyObject>> = msg_send![interruption, userInfo];
        let kind: Option<Retained<AnyObject>> =
            about.and_then(|about| msg_send![&*about, objectForKey: AVAudioSessionInterruptionTypeKey]);
        kind.is_some_and(|kind| {
            let kind: usize = msg_send![&*kind, unsignedIntegerValue];
            kind == BEGAN
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut error: *mut NSError = std::ptr::null_mut();
        let _: Bool =
            unsafe { msg_send![&*self.session, setActive: Bool::NO, withOptions: NOTIFY_OTHERS, error: &mut error] };
    }
}
