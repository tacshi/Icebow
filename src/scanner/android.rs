//! The scanner on Android: the back camera's picture in a `TextureView`,
//! each frame's brightness read for a QR code off the UI thread.
//!
//! It uses `android.hardware.Camera`, whose callbacks are interfaces that
//! [`proxy::implement`] can answer from Rust; Camera2's are abstract
//! classes, which would need a Java class of Icebow's own.

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
};

use nsh::{
    ComponentContext, Components, NativeComponent,
    jni::{
        JNIEnv,
        errors::Result as JniResult,
        objects::{GlobalRef, JByteArray, JObject, JObjectArray, JValue},
    },
    permissions::{self, Permission},
    proxy::{self, Proxy},
};
use nsh_core::JsonValue;

use super::NAME;

const CAMERA: &str = "android.permission.CAMERA";
/// The picture size asked of the camera: enough for a code across a
/// screen, little enough to read several times a second.
const WANTED: (i32, i32) = (1280, 720);

/// A frame's brightness, `width` by `height`, row after row.
struct Frame {
    luma: Vec<u8>,
    width: usize,
    height: usize,
}

#[derive(Default)]
struct State {
    /// The surface the picture goes to, once the view has one, and the view's size in pixels.
    surface: Option<(GlobalRef, i32, i32)>,
    granted: bool,
    camera: Option<GlobalRef>,
    /// The picture's size as the camera gives it (landscape), and how far it turns to stand upright.
    picture: (i32, i32, i32),
    frames: Option<Proxy>,
    frames_tx: Option<SyncSender<Option<Frame>>>,
    stopped: bool,
}

struct Shared {
    context: ComponentContext,
    view: GlobalRef,
    state: Mutex<State>,
    /// A frame is being read: the frames meanwhile are let go.
    reading: Arc<AtomicBool>,
    /// The picture's size, for the frame callback, which takes no lock.
    size: Arc<(AtomicUsize, AtomicUsize)>,
}

impl Shared {
    fn tell(&self, what: &str) {
        self.context.emit(what, JsonValue::Null);
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens the camera once the person allowed it and the view has a surface.
    fn start(self: &Arc<Self>, env: &mut JNIEnv<'_>) {
        let mut state = self.state();
        if state.stopped || !state.granted || state.camera.is_some() {
            return;
        }
        let Some((surface, ..)) = state.surface.clone() else { return };
        match self.open(env, &surface, &mut state) {
            Ok(true) => self.fit(env, &state),
            Ok(false) => {
                drop(state);
                self.tell("unavailable");
            }
            Err(error) => {
                let _ = env.exception_clear();
                log::warn!("the scanner could not open the camera: {error}");
                if let Some(camera) = state.camera.take() {
                    let _ = env.call_method(camera.as_obj(), "release", "()V", &[]);
                }
                drop(state);
                self.tell("unavailable");
            }
        }
    }

    /// Opens the back camera onto `surface`: whether there is one.
    fn open(self: &Arc<Self>, env: &mut JNIEnv<'_>, surface: &GlobalRef, state: &mut State) -> JniResult<bool> {
        let Some((id, facing)) = back_camera(env)? else { return Ok(false) };
        let camera_obj = env
            .call_static_method("android/hardware/Camera", "open", "(I)Landroid/hardware/Camera;", &[JValue::Int(id)])?
            .l()?;
        if camera_obj.is_null() {
            return Ok(false);
        }
        let camera = env.new_global_ref(camera_obj)?;
        state.camera = Some(camera.clone());
        let camera = camera.as_obj();
        let params = env.call_method(camera, "getParameters", "()Landroid/hardware/Camera$Parameters;", &[])?.l()?;
        if params.is_null() {
            return Ok(false);
        }
        let (width, height) = preview_size(env, &params)?;
        env.call_method(&params, "setPreviewSize", "(II)V", &[JValue::Int(width), JValue::Int(height)])?;
        let modes = env.call_method(&params, "getSupportedFocusModes", "()Ljava/util/List;", &[])?.l()?;
        let continuous = env.new_string("continuous-picture")?;
        if !modes.is_null()
            && env.call_method(&modes, "contains", "(Ljava/lang/Object;)Z", &[JValue::Object(&continuous)])?.z()?
        {
            env.call_method(&params, "setFocusMode", "(Ljava/lang/String;)V", &[JValue::Object(&continuous)])?;
        }
        env.call_method(
            camera,
            "setParameters",
            "(Landroid/hardware/Camera$Parameters;)V",
            &[JValue::Object(&params)],
        )?;
        let turn = upright(env, &self.view, facing)?;
        env.call_method(camera, "setDisplayOrientation", "(I)V", &[JValue::Int(turn)])?;
        state.picture = (width, height, turn);
        self.size.0.store(width as usize, Ordering::Relaxed);
        self.size.1.store(height as usize, Ordering::Relaxed);
        env.call_method(
            camera,
            "setPreviewTexture",
            "(Landroid/graphics/SurfaceTexture;)V",
            &[JValue::Object(surface.as_obj())],
        )?;
        let (frames, frames_tx) = self.frames(env)?;
        env.call_method(
            camera,
            "setPreviewCallback",
            "(Landroid/hardware/Camera$PreviewCallback;)V",
            &[JValue::Object(frames.as_obj())],
        )?;
        state.frames = Some(frames);
        state.frames_tx = Some(frames_tx);
        env.call_method(camera, "startPreview", "()V", &[])?;
        Ok(true)
    }

    /// Hands each frame's brightness to a thread that reads it, one at a time.
    fn frames(self: &Arc<Self>, env: &mut JNIEnv<'_>) -> JniResult<(Proxy, SyncSender<Option<Frame>>)> {
        let (send, receive) = sync_channel::<Option<Frame>>(1);
        let stop_tx = send.clone();
        let context = self.context.clone();
        let reading = Arc::clone(&self.reading);
        thread::Builder::new()
            .name("icebow-scanner".into())
            .spawn(move || read(receive, context, reading))
            .map_err(|_| nsh::jni::errors::Error::JavaException)?;
        let (reading, size) = (Arc::clone(&self.reading), Arc::clone(&self.size));
        let last_decode: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        let proxy = proxy::implement(env, &["android.hardware.Camera$PreviewCallback"], move |env, method, args| {
            if method == "onPreviewFrame" && !reading.load(Ordering::Acquire) {
                let now = std::time::Instant::now();
                let ready = last_decode
                    .lock()
                    .map(|mut prev| {
                        if prev.is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_millis(125)) {
                            *prev = Some(now);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(true);
                if !ready {
                    return Ok(None);
                }
                let data = JByteArray::from(env.get_object_array_element(args, 0)?);
                let (width, height) = (size.0.load(Ordering::Relaxed), size.1.load(Ordering::Relaxed));
                if let Some(luma) = luma(env, &data, width * height)? {
                    reading.store(true, Ordering::Release);
                    if send.try_send(Some(Frame { luma, width, height })).is_err() {
                        reading.store(false, Ordering::Release);
                    }
                }
            }
            Ok(None)
        })?;
        Ok((proxy, stop_tx))
    }

    /// Scales the picture to fill the view without stretching it, cutting off what overflows.
    fn fit(&self, env: &mut JNIEnv<'_>, state: &State) {
        let Some((_, view_w, view_h)) = state.surface else { return };
        let (width, height, turn) = state.picture;
        if view_w <= 0 || view_h <= 0 || width <= 0 || height <= 0 {
            return;
        }
        let (shown_w, shown_h) = if turn % 180 == 0 { (width, height) } else { (height, width) };
        let (picture, view) = (shown_w as f32 / shown_h as f32, view_w as f32 / view_h as f32);
        let (sx, sy) = if picture > view { (picture / view, 1.0) } else { (1.0, view / picture) };
        let fitted = (|| -> JniResult<()> {
            let matrix = env.new_object("android/graphics/Matrix", "()V", &[])?;
            env.call_method(
                &matrix,
                "setScale",
                "(FFFF)V",
                &[
                    JValue::Float(sx),
                    JValue::Float(sy),
                    JValue::Float(view_w as f32 / 2.0),
                    JValue::Float(view_h as f32 / 2.0),
                ],
            )?;
            env.call_method(
                self.view.as_obj(),
                "setTransform",
                "(Landroid/graphics/Matrix;)V",
                &[JValue::Object(&matrix)],
            )?;
            Ok(())
        })();
        if fitted.is_err() {
            let _ = env.exception_clear();
        }
    }

    /// Detaches any `SurfaceTextureListener` from `self.view` before dropping its JNI proxy.
    fn clear_listener(&self, env: &mut JNIEnv<'_>) {
        let null = JObject::null();
        let _ = env.call_method(
            self.view.as_obj(),
            "setSurfaceTextureListener",
            "(Landroid/view/TextureView$SurfaceTextureListener;)V",
            &[JValue::Object(&null)],
        );
        let _ = env.exception_clear();
    }

    /// Lets the camera go: when the view goes, or its surface does.
    fn close(&self, env: &mut JNIEnv<'_>, state: &mut State) {
        if let Some(camera) = state.camera.take() {
            let camera = camera.as_obj();
            let null = JObject::null();
            let _ = env.call_method(
                camera,
                "setPreviewCallback",
                "(Landroid/hardware/Camera$PreviewCallback;)V",
                &[JValue::Object(&null)],
            );
            let _ = env.call_method(camera, "stopPreview", "()V", &[]);
            let _ = env.call_method(camera, "release", "()V", &[]);
            let _ = env.exception_clear();
        }
        if let Some(tx) = state.frames_tx.take() {
            let _ = tx.try_send(None);
        }
        state.frames = None;
    }
}

/// Reads each frame it is handed until the scanner goes, telling each code it finds.
fn read(receive: Receiver<Option<Frame>>, context: ComponentContext, reading: Arc<AtomicBool>) {
    struct ResetReading(Arc<AtomicBool>);
    impl Drop for ResetReading {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    while let Ok(Some(Frame { luma, width, height })) = receive.recv() {
        let _reset = ResetReading(Arc::clone(&reading));
        if let Some(text) = super::code_in(&luma, width, height) {
            context.emit("code", JsonValue::String(text));
        }
    }
    reading.store(false, Ordering::Release);
}

/// The first `count` bytes of an NV21 frame, its brightness; `None` for a short one.
fn luma(env: &mut JNIEnv<'_>, data: &JByteArray<'_>, count: usize) -> JniResult<Option<Vec<u8>>> {
    if count == 0 || data.is_null() || (env.get_array_length(data)? as usize) < count {
        return Ok(None);
    }
    let mut signed = vec![0_i8; count];
    env.get_byte_array_region(data, 0, &mut signed)?;
    Ok(Some(signed.into_iter().map(|b| b as u8).collect()))
}

/// The first camera facing away from the person: its id, and how its sensor is turned.
fn back_camera(env: &mut JNIEnv<'_>) -> JniResult<Option<(i32, i32)>> {
    let count = env.call_static_method("android/hardware/Camera", "getNumberOfCameras", "()I", &[])?.i()?;
    let info = env.new_object("android/hardware/Camera$CameraInfo", "()V", &[])?;
    let mut any = None;
    for id in 0..count {
        env.call_static_method(
            "android/hardware/Camera",
            "getCameraInfo",
            "(ILandroid/hardware/Camera$CameraInfo;)V",
            &[JValue::Int(id), JValue::Object(&info)],
        )?;
        let facing = env.get_field(&info, "facing", "I")?.i()?;
        let orientation = env.get_field(&info, "orientation", "I")?.i()?;
        // CAMERA_FACING_BACK is 0.
        if facing == 0 {
            return Ok(Some((id, orientation)));
        }
        any.get_or_insert((id, orientation + 1000));
    }
    Ok(any)
}

/// How far the picture turns to stand upright on the screen as it is held.
/// `sensor` is the sensor's turn, plus 1000 for a camera facing the person.
fn upright(env: &mut JNIEnv<'_>, view: &GlobalRef, sensor: i32) -> JniResult<i32> {
    let display = env.call_method(view.as_obj(), "getDisplay", "()Landroid/view/Display;", &[])?.l()?;
    let rotation = if display.is_null() { 0 } else { env.call_method(&display, "getRotation", "()I", &[])?.i()? };
    let screen = rotation * 90;
    Ok(if sensor >= 1000 { (360 - (sensor - 1000 + screen) % 360) % 360 } else { (sensor - screen + 360) % 360 })
}

/// The preview size nearest [`WANTED`] the camera offers.
fn preview_size(env: &mut JNIEnv<'_>, params: &JObject<'_>) -> JniResult<(i32, i32)> {
    let sizes = env.call_method(params, "getSupportedPreviewSizes", "()Ljava/util/List;", &[])?.l()?;
    if sizes.is_null() {
        return Ok(WANTED);
    }
    let count = env.call_method(&sizes, "size", "()I", &[])?.i()?;
    let wanted = WANTED.0 * WANTED.1;
    let mut best = WANTED;
    let mut off = i32::MAX;
    for i in 0..count {
        let size = env.call_method(&sizes, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?.l()?;
        if size.is_null() {
            continue;
        }
        let width = env.get_field(&size, "width", "I")?.i()?;
        let height = env.get_field(&size, "height", "I")?.i()?;
        let gap = (width * height - wanted).abs();
        if gap < off {
            (best, off) = ((width, height), gap);
        }
    }
    Ok(best)
}

fn int_arg(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>, at: i32) -> JniResult<i32> {
    let boxed = env.get_object_array_element(args, at)?;
    env.call_method(&boxed, "intValue", "()I", &[])?.i()
}

/// Follows the view's surface: the camera starts on it once there is one, and goes with it.
fn surface_listener(shared: &Arc<Shared>, env: &mut JNIEnv<'_>) -> JniResult<Proxy> {
    let yes = env.get_static_field("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;")?.l()?;
    let yes = env.new_global_ref(yes)?;
    let shared = Arc::downgrade(shared);
    proxy::implement(env, &["android.view.TextureView$SurfaceTextureListener"], move |env, method, args| {
        let Some(shared) = shared.upgrade() else {
            return Ok((method == "onSurfaceTextureDestroyed").then(|| yes.clone()));
        };
        match method {
            "onSurfaceTextureAvailable" => {
                let surface = env.get_object_array_element(args, 0)?;
                let surface = env.new_global_ref(surface)?;
                let (width, height) = (int_arg(env, args, 1)?, int_arg(env, args, 2)?);
                shared.state().surface = Some((surface, width, height));
                shared.start(env);
                Ok(None)
            }
            "onSurfaceTextureSizeChanged" => {
                let (width, height) = (int_arg(env, args, 1)?, int_arg(env, args, 2)?);
                let mut state = shared.state();
                if let Some(surface) = state.surface.as_mut() {
                    (surface.1, surface.2) = (width, height);
                }
                shared.fit(env, &state);
                Ok(None)
            }
            "onSurfaceTextureDestroyed" => {
                let mut state = shared.state();
                shared.close(env, &mut state);
                state.surface = None;
                Ok(Some(yes.clone()))
            }
            _ => Ok(None),
        }
    })
}

struct Scanner {
    shared: Arc<Shared>,
    _listener: Proxy,
}

impl Scanner {
    fn new(context: ComponentContext) -> JniResult<Self> {
        context.with_env(|env| {
            let view = env.new_object(
                "android/view/TextureView",
                "(Landroid/content/Context;)V",
                &[JValue::Object(context.android_context().as_obj())],
            )?;
            let view = env.new_global_ref(view)?;
            let shared = Arc::new(Shared {
                context: context.clone(),
                view,
                state: Mutex::new(State::default()),
                reading: Arc::new(AtomicBool::new(false)),
                size: Arc::new((AtomicUsize::new(0), AtomicUsize::new(0))),
            });
            let listener = surface_listener(&shared, env)?;
            env.call_method(
                shared.view.as_obj(),
                "setSurfaceTextureListener",
                "(Landroid/view/TextureView$SurfaceTextureListener;)V",
                &[JValue::Object(listener.as_obj())],
            )?;
            Ok(Self { shared, _listener: listener })
        })
    }

    /// Asks for the camera if the person has not answered yet, then starts.
    fn look(&self) {
        match permissions::state(CAMERA) {
            Ok(Permission::Granted) => Self::grant_on_main(&self.shared),
            Ok(Permission::Default) => {
                let shared = Arc::downgrade(&self.shared);
                let asked = permissions::request(&[CAMERA]);
                let _ = thread::Builder::new().name("icebow-scanner-ask".into()).spawn(move || {
                    let answer = futures_executor::block_on(asked);
                    let Some(shared) = shared.upgrade() else { return };
                    if matches!(answer.as_deref(), Ok([Permission::Granted])) {
                        Scanner::grant_on_main(&shared);
                    } else if !shared.state().stopped {
                        shared.tell("refused");
                    }
                });
            }
            _ => self.shared.tell("refused"),
        }
    }

    /// Runs `grant` on Android's main Looper so `TextureView.setTransform()` is invoked on the UI thread.
    fn grant_on_main(shared: &Arc<Shared>) {
        static FINISHED_SCANNER_PROXIES: Mutex<Vec<Proxy>> = Mutex::new(Vec::new());
        if let Ok(mut done) = FINISHED_SCANNER_PROXIES.lock() {
            done.clear();
        }
        let shared_cb = Arc::clone(shared);
        let holder: Arc<Mutex<Option<Proxy>>> = Arc::new(Mutex::new(None));
        let holder_cb = Arc::clone(&holder);
        let _ = nsh::with_env(|env| {
            let runnable = proxy::implement(env, &["java.lang.Runnable"], move |env, method, _args| {
                if method == "run" {
                    shared_cb.state().granted = true;
                    shared_cb.start(env);
                    if let Some(proxy) = holder_cb.lock().ok().and_then(|mut slot| slot.take())
                        && let Ok(mut done) = FINISHED_SCANNER_PROXIES.lock()
                    {
                        done.push(proxy);
                    }
                }
                Ok(None)
            })?;
            let looper =
                env.call_static_method("android/os/Looper", "getMainLooper", "()Landroid/os/Looper;", &[])?.l()?;
            let handler = env.new_object("android/os/Handler", "(Landroid/os/Looper;)V", &[JValue::Object(&looper)])?;
            let runnable_ref = env.new_local_ref(runnable.as_obj())?;
            if let Ok(mut slot) = holder.lock() {
                *slot = Some(runnable);
            }
            let posted = env.call_method(&handler, "post", "(Ljava/lang/Runnable;)Z", &[JValue::Object(&runnable_ref)]);
            if !matches!(posted.and_then(|v| v.z()), Ok(true))
                && let Ok(mut slot) = holder.lock()
            {
                slot.take();
            }
            Ok(())
        });
    }
}

impl NativeComponent for Scanner {
    fn view(&self) -> &GlobalRef {
        &self.shared.view
    }

    fn set_prop(&mut self, _env: &mut JNIEnv<'_>, _name: &str, _value: Option<&JsonValue>) {}

    fn destroy(&mut self, env: &mut JNIEnv<'_>) {
        self.shared.clear_listener(env);
        let mut state = self.shared.state();
        state.stopped = true;
        self.shared.close(env, &mut state);
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        let needs_cleanup = {
            let mut state = self.shared.state();
            let needs = !state.stopped || state.camera.is_some();
            state.stopped = true;
            needs
        };
        if needs_cleanup {
            let shared = &self.shared;
            let _ = nsh::with_env(|env| {
                shared.clear_listener(env);
                let mut state = shared.state();
                shared.close(env, &mut state);
                Ok(())
            });
        }
    }
}

pub(crate) fn register(components: &Components) {
    components.register(
        NAME,
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            match Scanner::new(context.clone()) {
                Ok(scanner) => {
                    scanner.look();
                    Box::new(scanner)
                }
                Err(error) => {
                    log::warn!("the scanner could not make its view: {error}");
                    context.emit("unavailable", JsonValue::Null);
                    Box::new(Blank::new(&context))
                }
            }
        }),
    );
}

/// What shows when the scanner could not make its view: an empty one.
struct Blank(GlobalRef);

impl Blank {
    fn new(context: &ComponentContext) -> Self {
        let view = context.with_env(|env| {
            match env.new_object(
                "android/view/View",
                "(Landroid/content/Context;)V",
                &[JValue::Object(context.android_context().as_obj())],
            ) {
                Ok(view) if !view.is_null() => env.new_global_ref(view),
                _ => {
                    let _ = env.exception_clear();
                    let space = env.new_object(
                        "android/widget/Space",
                        "(Landroid/content/Context;)V",
                        &[JValue::Object(context.android_context().as_obj())],
                    )?;
                    if space.is_null() {
                        return Err(nsh::jni::errors::Error::NullPtr("Blank fallback Space was null"));
                    }
                    env.new_global_ref(space)
                }
            }
        });
        match view {
            Ok(view) => Self(view),
            Err(why) => {
                log::error!("blank scanner view fallback failed: {why}");
                panic!("android context unavailable");
            }
        }
    }
}

impl NativeComponent for Blank {
    fn view(&self) -> &GlobalRef {
        &self.0
    }

    fn set_prop(&mut self, _env: &mut JNIEnv<'_>, _name: &str, _value: Option<&JsonValue>) {}
}
