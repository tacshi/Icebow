//! The scanner on iOS: a capture session from the back camera to a layer that shows its
//! picture and to the system's reader of codes, which tells this view what it reads.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained, MainThreadBound};
use nsh_core::JsonValue;
use nsh_platform_ios::{ComponentContext, Components, NativeComponent};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureMetadataOutput,
    AVCaptureMetadataOutputObjectsDelegate, AVCaptureSession, AVCaptureVideoPreviewLayer,
    AVLayerVideoGravityResizeAspectFill, AVMediaTypeVideo, AVMetadataMachineReadableCodeObject, AVMetadataObject,
    AVMetadataObjectTypeQRCode,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
use objc2_ui_kit::{UIResponder, UIView};

use super::NAME;

/// A capture session, for the queue that starts and stops it.
struct Running(Retained<AVCaptureSession>);

// SAFETY: a capture session is started and stopped from any thread, and is meant to be from
// one that is not the main one: both wait for the camera.
unsafe impl Send for Running {}

impl Running {
    /// Starts the camera, on the queue that waits for it.
    fn start(self) {
        // SAFETY: see the `Send` above.
        cameras().exec_async(move || unsafe { self.session().startRunning() });
    }

    /// Stops the camera, after whatever started it.
    fn stop(self) {
        // SAFETY: see the `Send` above.
        cameras().exec_async(move || unsafe { self.session().stopRunning() });
    }

    /// The session, asked for as a whole so that a closure takes all of `self` with it.
    fn session(&self) -> &AVCaptureSession {
        &self.0
    }
}

/// Where sessions start and stop, one after another, off the thread that draws.
fn cameras() -> &'static DispatchQueue {
    static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| DispatchQueue::new("app.capyvibe.mayfly.scanner", DispatchQueueAttr::SERIAL))
}

struct Ivars {
    /// Tells the app what was read.
    context: ComponentContext,
    /// What the camera sees, as a layer under the view's own.
    preview: RefCell<Option<Retained<AVCaptureVideoPreviewLayer>>>,
    /// The session, while it looks.
    session: RefCell<Option<Retained<AVCaptureSession>>>,
}

define_class!(
    /// The camera's picture, and the one the reader of codes tells what it read.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MayflyScannerView"]
    #[ivars = Ivars]
    struct ScannerView;

    impl ScannerView {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: UIView's own layout, which this adds to.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            // A layer does not follow its view's size by itself.
            if let Some(preview) = self.ivars().preview.borrow().as_ref() {
                preview.setFrame(self.bounds());
            }
        }
    }

    unsafe impl NSObjectProtocol for ScannerView {}

    unsafe impl AVCaptureMetadataOutputObjectsDelegate for ScannerView {
        #[unsafe(method(captureOutput:didOutputMetadataObjects:fromConnection:))]
        fn read(
            &self,
            _output: &AVCaptureMetadataOutput,
            objects: &NSArray<AVMetadataObject>,
            _connection: &AVCaptureConnection,
        ) {
            for object in objects {
                let Ok(code) = object.downcast::<AVMetadataMachineReadableCodeObject>() else { continue };
                // SAFETY: a plain getter of the object the reader just made.
                if let Some(text) = unsafe { code.stringValue() } {
                    self.ivars().context.emit("code", JsonValue::String(text.to_string()));
                }
            }
        }
    }
);

impl ScannerView {
    fn new(context: ComponentContext, mtm: MainThreadMarker) -> Retained<Self> {
        let ivars = Ivars { context, preview: RefCell::new(None), session: RefCell::new(None) };
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: UIView's designated initializer.
        let view: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: CGRect::new(CGPoint::ZERO, CGSize::ZERO)] };
        view.setClipsToBounds(true);
        view
    }

    /// Looks, if the person lets it: the first time, the system asks them.
    fn look(&self, mtm: MainThreadMarker) {
        // SAFETY: a constant of the framework, and a read of what the person has decided.
        let Some(video) = (unsafe { AVMediaTypeVideo }) else { return self.tell("unavailable") };
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
        if status == AVAuthorizationStatus::Authorized {
            return self.start();
        }
        if status != AVAuthorizationStatus::NotDetermined {
            return self.tell("refused");
        }
        // The answer comes on a queue of the system's; the view is the main thread's.
        let view = Arc::new(MainThreadBound::new(self.retain(), mtm));
        let answered = RcBlock::new(move |granted: Bool| {
            let view = Arc::clone(&view);
            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else { return };
                let view = view.get(mtm);
                if granted.as_bool() { view.start() } else { view.tell("refused") }
            });
        });
        // SAFETY: the block is kept by the system until it has the answer.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered) };
    }

    fn tell(&self, what: &str) {
        self.ivars().context.emit(what, JsonValue::Null);
    }

    /// Joins the camera to the picture and to the reader, and starts it.
    fn start(&self) {
        if self.ivars().session.borrow().is_some() {
            return;
        }
        // SAFETY: the calls below are the framework's plain ones, made on the main thread
        // with objects made here; each `can` is asked before its `add`.
        let (Some(video), Some(fills)) = (unsafe { AVMediaTypeVideo }, unsafe { AVLayerVideoGravityResizeAspectFill })
        else {
            return self.tell("unavailable");
        };
        let Some(camera) = (unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video) }) else {
            return self.tell("unavailable");
        };
        let Ok(input) = (unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&camera) }) else {
            return self.tell("unavailable");
        };
        let session = unsafe { AVCaptureSession::new() };
        let output = unsafe { AVCaptureMetadataOutput::new() };
        unsafe {
            if !session.canAddInput(&input) || !session.canAddOutput(&output) {
                return self.tell("unavailable");
            }
            session.addInput(&input);
            session.addOutput(&output);
            // Only as the session's own does the reader know which codes it can read.
            output.setMetadataObjectsDelegate_queue(Some(ProtocolObject::from_ref(self)), Some(DispatchQueue::main()));
            output.setMetadataObjectTypes(Some(&NSArray::from_slice(&[AVMetadataObjectTypeQRCode])));
        }
        let preview = unsafe { AVCaptureVideoPreviewLayer::layerWithSession(&session) };
        unsafe { preview.setVideoGravity(fills) };
        preview.setFrame(self.bounds());
        self.layer().addSublayer(&preview);
        *self.ivars().preview.borrow_mut() = Some(preview);
        Running(session.clone()).start();
        *self.ivars().session.borrow_mut() = Some(session);
    }

    /// Stops looking: the camera's light goes out.
    fn stop(&self) {
        if let Some(preview) = self.ivars().preview.borrow_mut().take() {
            preview.removeFromSuperlayer();
        }
        if let Some(session) = self.ivars().session.borrow_mut().take() {
            Running(session).stop();
        }
    }
}

/// The scanner as the app's native view: it looks while it is on a screen.
struct Scanner {
    view: Retained<ScannerView>,
}

impl NativeComponent for Scanner {
    fn view(&self) -> &UIView {
        &self.view
    }

    fn set_prop(&mut self, _name: &str, _value: Option<&JsonValue>) {}
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.view.stop();
    }
}

/// Makes the scanner one of the app's native views.
pub(crate) fn register(components: &Components) {
    components.register(
        NAME,
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            let mtm = MainThreadMarker::new().expect("a view is made on the main thread");
            let view = ScannerView::new(context, mtm);
            view.look(mtm);
            Box::new(Scanner { view })
        }),
    );
}
