//! Android notification handling: FCM push token registration, foreign notification press routing
//! (tapping a push notification opens its session, Screen, or Rex inspector), interactive "Allow
//! once" / "Deny" actions for both local and remote push notifications, and end-to-end sealing key
//! management (`notices.key` inside the app's private files directory).

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, Once, OnceLock, PoisonError},
    time::Duration,
};

use icebow_proto::{Call, HostId, PushKind, SessionId};
use nsh::{
    jni::{
        JNIEnv,
        errors::{Error as JniError, Result as JniResult},
        objects::{GlobalRef, JClass, JObject, JString, JValue},
        sys::jint,
    },
    notifications::{ForeignNotification, ForeignNotificationHandler, set_foreign_handler},
};
use nsh_core::{element::run_on_main_thread, notifications::Notification};
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    watch,
};

use super::{Answers, Heard, constant_time_eq_hex, local_notice_token, picture, push_token::Token};

const BRIDGE_CLASS: &str = "dev/icebow/app/notices/NoticeBridge";
/// Android `BroadcastReceiver.goAsync()` permits ~10 seconds before ANR; cap delivery retries below it.
const ACTION_BUDGET: Duration = Duration::from_secs(8);

struct Told {
    tell: Mutex<UnboundedSender<Heard>>,
    kept: Mutex<Option<UnboundedReceiver<Heard>>>,
}

fn told() -> &'static Told {
    static TOLD: OnceLock<Told> = OnceLock::new();
    TOLD.get_or_init(|| {
        let (tell, kept) = unbounded_channel();
        Told { tell: Mutex::new(tell), kept: Mutex::new(Some(kept)) }
    })
}

fn tell(heard: Heard) {
    drop(told().tell.lock().unwrap_or_else(PoisonError::into_inner).send(heard));
}

fn token_channel() -> &'static watch::Sender<Option<Token>> {
    static TOKENS: OnceLock<watch::Sender<Option<Token>>> = OnceLock::new();
    TOKENS.get_or_init(|| watch::channel(None).0)
}

/// Cached `dev.icebow.app.notices.NoticeBridge` class looked up via the application's class loader
/// so worker threads (which only see the system class loader) can invoke bridge methods too.
static BRIDGE: OnceLock<GlobalRef> = OnceLock::new();

fn app_context<'local>(env: &mut JNIEnv<'local>) -> JniResult<JObject<'local>> {
    let raw = ndk_context::android_context().context();
    if raw.is_null() {
        return Err(JniError::NullPtr("ndk_context application context is not initialized"));
    }
    // SAFETY: `nsh-platform-android` stores a permanent global ref to the Application context.
    let global = unsafe { JObject::from_raw(raw.cast()) };
    env.new_local_ref(&global)
}

fn bridge_class<'local>(env: &mut JNIEnv<'local>) -> JniResult<JClass<'local>> {
    if let Some(cached) = BRIDGE.get() {
        let local = env.new_local_ref(cached.as_obj())?;
        return Ok(JClass::from(local));
    }
    let ctx = app_context(env)?;
    let loader = env.call_method(&ctx, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string("dev.icebow.app.notices.NoticeBridge")?;
    let cls = env
        .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?
        .l()?;
    if cls.is_null() {
        return Err(JniError::NullPtr("NoticeBridge class not found"));
    }
    if let Ok(global) = env.new_global_ref(&cls) {
        let _ = BRIDGE.set(global);
    }
    Ok(JClass::from(cls))
}

fn files_dir_from_context(env: &mut JNIEnv<'_>) -> JniResult<PathBuf> {
    let ctx = app_context(env)?;
    let file = env.call_method(&ctx, "getFilesDir", "()Ljava/io/File;", &[])?.l()?;
    if file.is_null() {
        return Err(JniError::NullPtr("Context.getFilesDir() returned null"));
    }
    let path_obj = env.call_method(&file, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
    let path_str = String::from(env.get_string(&JString::from(path_obj))?);
    Ok(PathBuf::from(path_str))
}

fn current_files_dir() -> Option<PathBuf> {
    nsh::with_env(files_dir_from_context).ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn write_key_atomic(dir: &Path, target: &Path, data: &[u8]) -> Option<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let tmp = dir.join(format!(".notices.key.{}.tmp", std::process::id()));
    {
        let mut file =
            std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).ok()?;
        file.write_all(data).ok()?;
        file.sync_all().ok()?;
    }
    std::fs::rename(&tmp, target).ok()?;
    Some(())
}

fn master_key_in(dir: &Path) -> Option<String> {
    let kept = dir.join("notices.key");
    let key = super::push_token::read_or_create_master_key(&kept, || {
        let mut made = vec![0; 32];
        getrandom::fill(&mut made).ok()?;
        write_key_atomic(dir, &kept, &made)?;
        Some(made)
    })?;
    Some(hex(&key))
}

fn master_key() -> Option<String> {
    let dir = current_files_dir()?;
    master_key_in(&dir)
}

fn publish_token(raw: String) {
    let value = raw.trim().to_owned();
    if value.is_empty() {
        return;
    }
    token_channel().send_replace(Some(Token { value, sandbox: false, key: master_key(), kind: PushKind::Fcm }));
}

fn on_ui_thread() -> bool {
    nsh::with_env(|env| {
        let main = env.call_static_method("android/os/Looper", "getMainLooper", "()Landroid/os/Looper;", &[])?.l()?;
        let mine = env.call_static_method("android/os/Looper", "myLooper", "()Landroid/os/Looper;", &[])?.l()?;
        Ok(!mine.is_null() && env.is_same_object(&main, &mine)?)
    })
    .unwrap_or(false)
}

struct Hears;

impl ForeignNotificationHandler for Hears {
    fn pressed(&self, notification: &ForeignNotification) {
        let tag = notification.extras.get("icebow_notice_tag").and_then(|v| v.as_str());
        let nonce = notification.extras.get("icebow_notice_nonce").and_then(|v| v.as_str());
        reconcile_group_summary(tag, nonce);
        if let Some(heard) = super::android_pressed_heard(&notification.extras) {
            tell(heard);
        }
    }
}

/// Ensures the Android foreign-notification press handler and JNI bridge callbacks are active.
pub(super) fn hear() {
    static HEARING: Once = Once::new();
    HEARING.call_once(|| {
        if on_ui_thread() {
            set_foreign_handler(Hears);
        } else {
            drop(run_on_main_thread(|| set_foreign_handler(Hears)));
        }
        let _ = nsh::with_env(|env| {
            let cls = bridge_class(env)?;
            env.call_static_method(&cls, "markNativeReady", "()V", &[])?;
            let ctx = app_context(env)?;
            let cached = env
                .call_static_method(
                    &cls,
                    "getCachedToken",
                    "(Landroid/content/Context;)Ljava/lang/String;",
                    &[JValue::Object(&ctx)],
                )?
                .l()?;
            if !cached.is_null() {
                let token = String::from(env.get_string(&JString::from(cached))?);
                if !token.is_empty() {
                    publish_token(token);
                }
            }
            Ok(())
        });
    });
}

pub(super) fn heard() -> (UnboundedSender<Heard>, UnboundedReceiver<Heard>) {
    hear();
    let told = told();
    let kept = told.kept.lock().unwrap_or_else(PoisonError::into_inner).take();
    let mut tell = told.tell.lock().unwrap_or_else(PoisonError::into_inner);
    let heard = kept.unwrap_or_else(|| {
        let (fresh, heard) = unbounded_channel();
        *tell = fresh;
        heard
    });
    (tell.clone(), heard)
}

pub(super) fn set_foreground(active: bool) {
    let _ = nsh::with_env(|env| {
        let cls = bridge_class(env)?;
        let ctx = app_context(env)?;
        env.call_static_method(
            &cls,
            "setForeground",
            "(Landroid/content/Context;Z)V",
            &[JValue::Object(&ctx), JValue::Bool(u8::from(active))],
        )?;
        Ok(())
    });
}

fn reconcile_group_summary(tag: Option<&str>, nonce: Option<&str>) {
    let _ = nsh::with_env(|env| {
        let cls = bridge_class(env)?;
        let ctx = app_context(env)?;
        let tag_j = match tag {
            Some(t) if !t.is_empty() => JObject::from(env.new_string(t)?),
            _ => JObject::null(),
        };
        let nonce_j = match nonce {
            Some(n) if !n.is_empty() => JObject::from(env.new_string(n)?),
            _ => JObject::null(),
        };
        env.call_static_method(
            &cls,
            "reconcileGroupSummary",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(&ctx), JValue::Object(&tag_j), JValue::Object(&nonce_j)],
        )?;
        Ok(())
    });
}

pub(super) fn show(notice: &Notification) -> bool {
    let res = nsh::with_env(|env| {
        let cls = bridge_class(env)?;
        let ctx = app_context(env)?;
        let id = env.new_string(&notice.id)?;
        let title = env.new_string(&notice.title)?;
        let body = env.new_string(&notice.body)?;
        let picture = match picture(notice) {
            Some(png) => JObject::from(env.byte_array_from_slice(png)?),
            None => JObject::null(),
        };
        let posted = env
            .call_static_method(
                &cls,
                "postLocalNotice",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;[B)Z",
                &[
                    JValue::Object(&ctx),
                    JValue::Object(&id),
                    JValue::Object(&title),
                    JValue::Object(&body),
                    JValue::Object(&picture),
                ],
            )?
            .z()?;
        Ok(posted)
    });
    match res {
        Ok(posted) => posted,
        Err(err) => {
            log::warn!("notices: could not show Android local notification: {err}");
            false
        }
    }
}

pub(super) fn close(id: &str) {
    let res = nsh::with_env(|env| {
        let cls = bridge_class(env)?;
        let ctx = app_context(env)?;
        let id_j = env.new_string(id)?;
        env.call_static_method(
            &cls,
            "closeLocalNotice",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(&ctx), JValue::Object(&id_j)],
        )?;
        Ok(())
    });
    if let Err(err) = res {
        log::warn!("notices: could not close Android local notification: {err}");
    }
}

pub(crate) fn ask_token() {
    // Ensure `notices.key` is provisioned before FCM registration returns so the first `Call::Push`
    // immediately carries the derived per-host sealing key.
    let _ = master_key();
    let res = nsh::with_env(|env| {
        let cls = bridge_class(env)?;
        let ctx = app_context(env)?;
        env.call_static_method(&cls, "requestPushToken", "(Landroid/content/Context;)V", &[JValue::Object(&ctx)])?;
        Ok(())
    });
    if let Err(err) = res {
        log::warn!("notices: could not request Android FCM push token: {err}");
    }
}

pub(crate) fn tokens() -> watch::Receiver<Option<Token>> {
    token_channel().subscribe()
}

pub(super) fn ask(notice: &Notification, answers: &Answers) -> bool {
    let home = answers.home.to_string_lossy().into_owned();
    let res = nsh::with_env(|env| {
        let cls = bridge_class(env)?;
        let ctx = app_context(env)?;
        let id = env.new_string(&notice.id)?;
        let title = env.new_string(&notice.title)?;
        let body = env.new_string(&notice.body)?;
        let home_j = env.new_string(&home)?;
        let session = env.new_string(&answers.session.0)?;
        let request = env.new_string(&answers.request)?;
        let allow = env.new_string(&answers.allow)?;
        let deny = env.new_string(&answers.deny)?;
        let local_token = env.new_string(local_notice_token())?;
        let picture = match picture(notice) {
            Some(png) => JObject::from(env.byte_array_from_slice(png)?),
            None => JObject::null(),
        };
        let posted = env
            .call_static_method(
                &cls,
                "postLocalAsk",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;[B)Z",
                &[
                    JValue::Object(&ctx),
                    JValue::Object(&id),
                    JValue::Object(&title),
                    JValue::Object(&body),
                    JValue::Object(&home_j),
                    JValue::Object(&session),
                    JValue::Object(&request),
                    JValue::Object(&allow),
                    JValue::Object(&deny),
                    JValue::Object(&local_token),
                    JValue::Object(&picture),
                ],
            )?
            .z()?;
        Ok(posted)
    });
    match res {
        Ok(posted) => posted,
        Err(err) => {
            log::warn!("notices: could not show Android interactive notification: {err}");
            false
        }
    }
}

fn read_jstring(env: &mut JNIEnv<'_>, value: &JString<'_>) -> String {
    if value.is_null() { String::new() } else { env.get_string(value).map(String::from).unwrap_or_default() }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_icebow_app_notices_NoticeBridge_nativeOnPushToken(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    token: JString<'_>,
) {
    let token = read_jstring(&mut env, &token);
    if !token.is_empty() {
        publish_token(token);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_icebow_app_notices_NoticeBridge_nativeOnPushTokenError(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    error: JString<'_>,
) {
    let error = read_jstring(&mut env, &error);
    log::warn!("notices: Android push token unavailable: {error}");
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_icebow_app_notices_NoticeBridge_nativeHandleAction(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    files_dir: JString<'_>,
    kind: JString<'_>,
    host_or_home: JString<'_>,
    session: JString<'_>,
    request: JString<'_>,
    allow: JString<'_>,
    deny: JString<'_>,
    choice: JString<'_>,
    verified: JString<'_>,
) -> jint {
    const ACTION_UNREACHED: jint = 0;
    const ACTION_DELIVERED: jint = 1;
    const ACTION_REJECTED: jint = 2;

    let files_dir = PathBuf::from(read_jstring(&mut env, &files_dir));
    let kind = read_jstring(&mut env, &kind);
    let host_or_home = read_jstring(&mut env, &host_or_home);
    let session = SessionId(read_jstring(&mut env, &session));
    let request = read_jstring(&mut env, &request);
    let allow = read_jstring(&mut env, &allow);
    let deny = read_jstring(&mut env, &deny);
    let choice = read_jstring(&mut env, &choice);
    let verified = read_jstring(&mut env, &verified);

    if session.0.is_empty() || request.is_empty() || (choice != allow && choice != deny) {
        return ACTION_REJECTED;
    }

    let home: Box<dyn Fn() -> Option<PathBuf>> = match kind.as_str() {
        "push" => {
            let host_id = HostId(host_or_home);
            let Some(master) = master_key_in(&files_dir) else {
                log::warn!("notices: rejected Android push action without notices.key");
                return ACTION_REJECTED;
            };
            if !icebow_link::verify_push_action(&master, &host_id, &session, &request, &allow, &deny, &verified) {
                log::warn!("notices: rejected unverified Android push action for {}", session.0);
                return ACTION_REJECTED;
            }
            Box::new(move || {
                crate::desk::home_of(&host_id)
                    .or_else(|| crate::desk::home_of_in(&files_dir.join("nsh").join("dev.icebow.app"), &host_id))
                    .or_else(|| crate::desk::home_of_in(&files_dir, &host_id))
            })
        }
        "local" => {
            if !constant_time_eq_hex(&verified, local_notice_token()) {
                log::warn!("notices: rejected unverified Android local notification action for {}", session.0);
                return ACTION_REJECTED;
            }
            let home = PathBuf::from(host_or_home);
            Box::new(move || Some(home.clone()))
        }
        _ => return ACTION_REJECTED,
    };

    // Pass a no-op fallback callback because `NoticeActionReceiver` handles user-visible fallback
    // notifications via `appContext` directly (which works even on cold start without an Activity).
    let delivered = super::answer::deliver_blocking(
        home,
        Call::Choose { session, request, choice, override_agent: None, override_chosen: Vec::new() },
        ACTION_BUDGET,
        || {},
    );
    if delivered { ACTION_DELIVERED } else { ACTION_UNREACHED }
}

#[allow(dead_code)]
struct JniFn(*const ());
// SAFETY: Function pointers are immutable process-wide addresses.
unsafe impl Sync for JniFn {}

/// Ensures the linker keeps our `Java_dev_icebow_app_notices_NoticeBridge_*` JNI entrypoints in
/// both `icebow-android` debug builds and `nsh package` release builds.
#[used]
static KEEP_JNI_EXPORTS: [JniFn; 3] = [
    JniFn(Java_dev_icebow_app_notices_NoticeBridge_nativeOnPushToken as *const ()),
    JniFn(Java_dev_icebow_app_notices_NoticeBridge_nativeOnPushTokenError as *const ()),
    JniFn(Java_dev_icebow_app_notices_NoticeBridge_nativeHandleAction as *const ()),
];

#[allow(dead_code)]
const _: &str = BRIDGE_CLASS;
