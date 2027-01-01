//! Native Android speech-to-text dictation using `android.speech.SpeechRecognizer`
//! and a Rust-backed `android.speech.RecognitionListener` proxy.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use nsh::{
    jni::{
        JNIEnv,
        errors::Result as JniResult,
        objects::{GlobalRef, JObject, JObjectArray, JString, JValue},
    },
    proxy::{self, Proxy},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{
    Event, NOT_HERE, NOT_STARTED, Source, Trouble,
    hearing::{Hearing, TimeLeft},
};
use crate::audio::microphone;

const RECOGNITION_LISTENER: &str = "android.speech.RecognitionListener";
const ACTION_RECOGNIZE_SPEECH: &str = "android.speech.action.RECOGNIZE_SPEECH";
const EXTRA_LANGUAGE_MODEL: &str = "android.speech.extra.LANGUAGE_MODEL";
const LANGUAGE_MODEL_FREE_FORM: &str = "free_form";
const EXTRA_PARTIAL_RESULTS: &str = "android.speech.extra.PARTIAL_RESULTS";
const EXTRA_CALLING_PACKAGE: &str = "calling_package";
const RESULTS_RECOGNITION: &str = "results_recognition";

// android.speech.SpeechRecognizer error codes
const ERROR_NETWORK_TIMEOUT: i32 = 1;
const ERROR_NETWORK: i32 = 2;
const ERROR_AUDIO: i32 = 3;
const ERROR_CLIENT: i32 = 5;
const ERROR_SPEECH_TIMEOUT: i32 = 6;
const ERROR_NO_MATCH: i32 = 7;
const ERROR_RECOGNIZER_BUSY: i32 = 8;
const ERROR_INSUFFICIENT_PERMISSIONS: i32 = 9;

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// What is there of a recognition on Android's main thread, which alone may use it.
struct Active {
    generation: u64,
    recognizer: GlobalRef,
    listener: Proxy,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
/// Completed proxies kept alive until the next main-thread post so a proxy
/// is never dropped re-entrantly inside its own callback.
static FINISHED_PROXIES: Mutex<Vec<Proxy>> = Mutex::new(Vec::new());

/// Android's recognizer listens to the microphone by itself, and to nothing else.
pub(super) async fn dictate(hearing: Hearing) -> Result<Event, Trouble> {
    let Hearing { source: Source::Microphone, mut finish, tell } = hearing else {
        return Err(Trouble::Known("app.dictation.own_microphone_only"));
    };
    microphone::allowed().await?;
    let (mut recognition, mut events) = Recognition::start();
    let mut time_left = TimeLeft::default();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(event @ (Event::Final(_) | Event::Stopped | Event::Error(_))) => return Ok(event),
                Some(event) => {
                    let _ = tell.send(event);
                }
                None => return Ok(Event::Stopped),
            },
            _ = finish.wait_for(|finish| *finish), if !time_left.finishing() => {
                recognition.finish();
                time_left.finish();
            }
            () = time_left.over() => return Ok(Event::Stopped),
        }
    }
}

/// One recognition, over when this is dropped. What is asked of it is done in that order.
struct Recognition(u64);

impl Recognition {
    fn start() -> (Self, UnboundedReceiver<Event>) {
        let (tx, events) = unbounded_channel();
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        post_to_main(move |env| {
            // One that another takes the place of may not have been dropped yet.
            let before = ACTIVE.lock().ok().and_then(|slot| slot.as_ref().map(|active| active.generation));
            if let Some(before) = before {
                end(env, before);
            }
            if let Err(why) = begin_listening(env, generation, tx.clone()) {
                let _ = env.exception_clear();
                let _ = tx.send(Event::Error(why));
            }
        });
        (Self(generation), events)
    }

    /// Has it make out what it has heard, and hear no more.
    fn finish(&mut self) {
        let generation = self.0;
        post_to_main(move |env| {
            if let Ok(slot) = ACTIVE.lock()
                && let Some(active) = slot.as_ref().filter(|active| active.generation == generation)
            {
                let _ = env.call_method(active.recognizer.as_obj(), "stopListening", "()V", &[]);
                let _ = env.exception_clear();
            }
        });
    }
}

impl Drop for Recognition {
    fn drop(&mut self) {
        let generation = self.0;
        post_to_main(move |env| end(env, generation));
    }
}

fn post_to_main(task: impl FnOnce(&mut JNIEnv<'_>) + Send + 'static) {
    let task = Arc::new(Mutex::new(Some(Box::new(task) as Box<dyn FnOnce(&mut JNIEnv<'_>) + Send>)));
    let holder: Arc<Mutex<Option<Proxy>>> = Arc::new(Mutex::new(None));
    let holder_cb = Arc::clone(&holder);

    let posted = nsh::with_env(|env| {
        let runnable = proxy::implement(env, &["java.lang.Runnable"], move |env, method, _args| {
            if method == "run" {
                // Drain proxies from earlier completed runnables on the single-threaded main looper,
                // guaranteeing their Java `run()` frames have already returned before dropping.
                if let Ok(mut done) = FINISHED_PROXIES.lock() {
                    done.clear();
                }
                let f = task.lock().ok().and_then(|mut slot| slot.take());
                if let Some(f) = f {
                    f(env);
                }
                if let Some(proxy) = holder_cb.lock().ok().and_then(|mut slot| slot.take())
                    && let Ok(mut done) = FINISHED_PROXIES.lock()
                {
                    done.push(proxy);
                }
            }
            Ok(None)
        })?;
        let looper = env.call_static_method("android/os/Looper", "getMainLooper", "()Landroid/os/Looper;", &[])?.l()?;
        let handler = env.new_object("android/os/Handler", "(Landroid/os/Looper;)V", &[JValue::Object(&looper)])?;
        let runnable_ref = env.new_local_ref(runnable.as_obj())?;
        // Store the proxy before posting so the main looper cannot run and miss it.
        if let Ok(mut slot) = holder.lock() {
            *slot = Some(runnable);
        }
        let posted = env.call_method(&handler, "post", "(Ljava/lang/Runnable;)Z", &[JValue::Object(&runnable_ref)]);
        let ok = match posted {
            Ok(val) => val.z().unwrap_or(false),
            Err(err) => {
                if let Ok(mut slot) = holder.lock() {
                    slot.take();
                }
                return Err(err);
            }
        };
        if !ok && let Ok(mut slot) = holder.lock() {
            slot.take();
        }
        Ok(())
    });
    if let Err(err) = posted {
        log::warn!("voice: could not post to Android main looper: {err}");
    }
}

fn begin_listening(env: &mut JNIEnv<'_>, generation: u64, tx: UnboundedSender<Event>) -> Result<(), Trouble> {
    let raw_ctx = ndk_context::android_context().context();
    if raw_ctx.is_null() {
        return Err(NOT_STARTED);
    }
    let context = unsafe { JObject::from_raw(raw_ctx.cast()) };

    let available = env
        .call_static_method(
            "android/speech/SpeechRecognizer",
            "isRecognitionAvailable",
            "(Landroid/content/Context;)Z",
            &[JValue::Object(&context)],
        )
        .and_then(|v| v.z())
        .unwrap_or_else(|_| {
            let _ = env.exception_clear();
            false
        });
    if !available {
        return Err(NOT_HERE);
    }

    let recognizer_obj = env
        .call_static_method(
            "android/speech/SpeechRecognizer",
            "createSpeechRecognizer",
            "(Landroid/content/Context;)Landroid/speech/SpeechRecognizer;",
            &[JValue::Object(&context)],
        )
        .and_then(|v| v.l())
        .map_err(|_| NOT_STARTED)?;
    if recognizer_obj.is_null() {
        return Err(NOT_STARTED);
    }
    let recognizer = env.new_global_ref(&recognizer_obj).map_err(|_| NOT_STARTED)?;

    let tx_cb = tx.clone();
    let listener = proxy::implement(env, &[RECOGNITION_LISTENER], move |env, method, args| {
        handle_listener(env, generation, &tx_cb, method, args);
        Ok(None)
    })
    .map_err(|_| NOT_STARTED)?;

    env.call_method(
        recognizer.as_obj(),
        "setRecognitionListener",
        "(Landroid/speech/RecognitionListener;)V",
        &[JValue::Object(listener.as_obj())],
    )
    .map_err(|_| NOT_STARTED)?;

    let action = env.new_string(ACTION_RECOGNIZE_SPEECH).map_err(|_| NOT_STARTED)?;
    let intent = env
        .new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::Object(&action)])
        .map_err(|_| NOT_STARTED)?;

    put_string_extra(env, &intent, EXTRA_LANGUAGE_MODEL, LANGUAGE_MODEL_FREE_FORM).map_err(|_| NOT_STARTED)?;
    put_bool_extra(env, &intent, EXTRA_PARTIAL_RESULTS, true).map_err(|_| NOT_STARTED)?;
    if let Ok(pkg) = env.call_method(&context, "getPackageName", "()Ljava/lang/String;", &[]).and_then(|v| v.l())
        && !pkg.is_null()
        && let Ok(pkg_str) = env.get_string(&JString::from(pkg))
    {
        let _ = put_string_extra(env, &intent, EXTRA_CALLING_PACKAGE, pkg_str.to_str().unwrap_or_default());
    }
    let _ = env.exception_clear();

    if let Ok(mut slot) = ACTIVE.lock() {
        *slot = Some(Active { generation, recognizer: recognizer.clone(), listener });
    }

    if env
        .call_method(recognizer.as_obj(), "startListening", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])
        .is_err()
    {
        let _ = env.exception_clear();
        end(env, generation);
        return Err(NOT_STARTED);
    }

    Ok(())
}

fn handle_listener(
    env: &mut JNIEnv<'_>,
    generation: u64,
    tx: &UnboundedSender<Event>,
    method: &str,
    args: &JObjectArray<'_>,
) {
    let is_current = ACTIVE.lock().ok().is_some_and(|slot| slot.as_ref().is_some_and(|a| a.generation == generation));
    if !is_current {
        return;
    }

    match method {
        "onReadyForSpeech" => {
            let _ = tx.send(Event::Started);
        }
        "onRmsChanged" => {
            if let Ok(boxed) = env.get_object_array_element(args, 0)
                && !boxed.is_null()
                && let Ok(rms) = env.call_method(&boxed, "floatValue", "()F", &[]).and_then(|v| v.f())
            {
                let level = ((rms + 2.0) / 12.0).clamp(0.0, 1.0);
                let _ = tx.send(Event::Level(level));
            }
            let _ = env.exception_clear();
        }
        "onPartialResults" => {
            if let Some(spoken) = first_result(env, args)
                && !spoken.trim().is_empty()
            {
                let _ = tx.send(Event::Partial(spoken));
            }
        }
        "onResults" => {
            if let Some(spoken) = first_result(env, args)
                && !spoken.trim().is_empty()
            {
                let _ = tx.send(Event::Final(spoken));
            } else {
                let _ = tx.send(Event::Stopped);
            }
            end(env, generation);
        }
        "onError" => {
            let code = env
                .get_object_array_element(args, 0)
                .ok()
                .filter(|obj| !obj.is_null())
                .and_then(|obj| env.call_method(&obj, "intValue", "()I", &[]).and_then(|v| v.i()).ok())
                .unwrap_or(0);
            let _ = env.exception_clear();
            let _ = tx.send(match code {
                ERROR_SPEECH_TIMEOUT | ERROR_NO_MATCH | ERROR_CLIENT => Event::Stopped,
                ERROR_INSUFFICIENT_PERMISSIONS => Event::Error(microphone::android::NOT_ALLOWED),
                ERROR_NETWORK_TIMEOUT | ERROR_NETWORK => Event::Error(Trouble::Known("app.dictation.no_network")),
                ERROR_AUDIO => Event::Error(Trouble::Known("app.dictation.microphone_not_opened")),
                ERROR_RECOGNIZER_BUSY => Event::Error(Trouble::Known("app.dictation.recognition_busy")),
                _ => Event::Error(Trouble::Known("app.dictation.recognition_stopped")),
            });
            end(env, generation);
        }
        _ => {}
    }
}

fn first_result(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>) -> Option<String> {
    let out = first_result_inner(env, args);
    let _ = env.exception_clear();
    out
}

fn first_result_inner(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>) -> Option<String> {
    let bundle = env.get_object_array_element(args, 0).ok()?;
    if bundle.is_null() {
        return None;
    }
    let key = env.new_string(RESULTS_RECOGNITION).ok()?;
    let list = env
        .call_method(
            &bundle,
            "getStringArrayList",
            "(Ljava/lang/String;)Ljava/util/ArrayList;",
            &[JValue::Object(&key)],
        )
        .and_then(|v| v.l())
        .ok()?;
    if list.is_null() {
        return None;
    }
    let size = env.call_method(&list, "size", "()I", &[]).and_then(|v| v.i()).ok()?;
    if size <= 0 {
        return None;
    }
    let first = env.call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(0)]).and_then(|v| v.l()).ok()?;
    if first.is_null() {
        return None;
    }
    env.get_string(&JString::from(first)).ok().map(String::from)
}

fn put_string_extra(env: &mut JNIEnv<'_>, intent: &JObject<'_>, key: &str, value: &str) -> JniResult<()> {
    let k = env.new_string(key)?;
    let v = env.new_string(value)?;
    let _ = env.call_method(
        intent,
        "putExtra",
        "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
        &[JValue::Object(&k), JValue::Object(&v)],
    )?;
    Ok(())
}

fn put_bool_extra(env: &mut JNIEnv<'_>, intent: &JObject<'_>, key: &str, value: bool) -> JniResult<()> {
    let k = env.new_string(key)?;
    let _ = env.call_method(
        intent,
        "putExtra",
        "(Ljava/lang/String;Z)Landroid/content/Intent;",
        &[JValue::Object(&k), JValue::Bool(u8::from(value))],
    )?;
    Ok(())
}

fn end(env: &mut JNIEnv<'_>, generation: u64) {
    let active = ACTIVE.lock().ok().and_then(|mut slot| slot.take_if(|active| active.generation == generation));
    let Some(active) = active else { return };
    for last in ["cancel", "destroy"] {
        let _ = env.call_method(active.recognizer.as_obj(), last, "()V", &[]);
        let _ = env.exception_clear();
    }
    if let Ok(mut done) = FINISHED_PROXIES.lock() {
        done.push(active.listener);
    }
}
