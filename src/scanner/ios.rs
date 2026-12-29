use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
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
    runtime::{AnyClass, AnyObject, Bool, ProtocolObject},
};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureDeviceRotationCoordinator, AVCaptureMetadataOutput, AVCaptureMetadataOutputObjectsDelegate,
    AVCaptureSession, AVCaptureVideoPreviewLayer, AVLayerVideoGravityResizeAspectFill, AVMediaTypeVideo,
    AVMetadataMachineReadableCodeObject, AVMetadataObject, AVMetadataObjectTypeQRCode,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSKeyValueObservingOptions, NSObject, NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSString,
    ns_string,
};
use objc2_ui_kit::{UIInterfaceOrientation, UIResponder, UIView};

use super::NAME;

static ROTATION_MARKER: u8 = 0;
const ROTATION_CONTEXT: *mut c_void = (&raw const ROTATION_MARKER).cast_mut().cast();

fn preview_angle_key() -> &'static NSString {
    ns_string!("videoRotationAngleForHorizonLevelPreview")
}

struct Running(Retained<AVCaptureSession>);

unsafe impl Send for Running {}

impl Running {
    fn start(self) {
        cameras().exec_async(move || unsafe { self.session().startRunning() });
    }

    fn stop(self) {
        cameras().exec_async(move || unsafe { self.session().stopRunning() });
    }

    fn session(&self) -> &AVCaptureSession {
        &self.0
    }
}

fn cameras() -> &'static DispatchQueue {
    static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| DispatchQueue::new("dev.icebow.app.scanner", DispatchQueueAttr::SERIAL))
}

struct Ivars {
    context: ComponentContext,
    preview: RefCell<Option<Retained<AVCaptureVideoPreviewLayer>>>,
    rotation: RefCell<Option<Retained<AVCaptureDeviceRotationCoordinator>>>,
    session: RefCell<Option<Retained<AVCaptureSession>>>,
    output: RefCell<Option<Retained<AVCaptureMetadataOutput>>>,
    stopped: Cell<bool>,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IcebowScannerView"]
    #[ivars = Ivars]
    struct ScannerView;

    impl ScannerView {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            if let Some(preview) = self.ivars().preview.borrow().as_ref() {
                preview.setFrame(self.bounds());
            }
            self.rotate_preview();
        }

        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            key: Option<&NSString>,
            object: Option<&AnyObject>,
            change: Option<&AnyObject>,
            context: *mut c_void,
        ) {
            if context == ROTATION_CONTEXT {
                self.rotate_preview();
            } else {
                let _: () = unsafe {
                    msg_send![super(self), observeValueForKeyPath: key, ofObject: object, change: change, context: context]
                };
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
            if self.ivars().stopped.get() {
                return;
            }
            for object in objects {
                let Ok(code) = object.downcast::<AVMetadataMachineReadableCodeObject>() else { continue };
                if let Some(text) = unsafe { code.stringValue() } {
                    self.ivars().context.emit("code", JsonValue::String(text.to_string()));
                }
            }
        }
    }
);

impl ScannerView {
    fn new(context: ComponentContext, mtm: MainThreadMarker) -> Retained<Self> {
        let ivars = Ivars {
            context,
            preview: RefCell::new(None),
            rotation: RefCell::new(None),
            session: RefCell::new(None),
            output: RefCell::new(None),
            stopped: Cell::new(false),
        };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let view: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: CGRect::new(CGPoint::ZERO, CGSize::ZERO)] };
        view.setClipsToBounds(true);
        view
    }

    fn look(&self, mtm: MainThreadMarker) {
        let Some(video) = (unsafe { AVMediaTypeVideo }) else { return self.tell("unavailable") };
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
        if status == AVAuthorizationStatus::Authorized {
            return self.start();
        }
        if status != AVAuthorizationStatus::NotDetermined {
            return self.tell("refused");
        }
        let view = Arc::new(MainThreadBound::new(self.retain(), mtm));
        let answered = RcBlock::new(move |granted: Bool| {
            let view = Arc::clone(&view);
            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else { return };
                let view = view.get(mtm);
                if view.ivars().stopped.get() {
                    return;
                }
                if granted.as_bool() { view.start() } else { view.tell("refused") }
            });
        });
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered) };
    }

    fn tell(&self, what: &str) {
        self.ivars().context.emit(what, JsonValue::Null);
    }

    fn start(&self) {
        if self.ivars().stopped.get() || self.ivars().session.borrow().is_some() {
            return;
        }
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
            if !session.canAddInput(&input) {
                return self.tell("unavailable");
            }
            session.addInput(&input);
            if !session.canAddOutput(&output) {
                return self.tell("unavailable");
            }
            session.addOutput(&output);
            let available = output.availableMetadataObjectTypes();
            if !available.iter().any(|kind| &*kind == AVMetadataObjectTypeQRCode) {
                return self.tell("unavailable");
            }
            output.setMetadataObjectsDelegate_queue(Some(ProtocolObject::from_ref(self)), Some(DispatchQueue::main()));
            output.setMetadataObjectTypes(Some(&NSArray::from_slice(&[AVMetadataObjectTypeQRCode])));
        }
        let preview = unsafe { AVCaptureVideoPreviewLayer::layerWithSession(&session) };
        unsafe { preview.setVideoGravity(fills) };
        preview.setFrame(self.bounds());
        self.layer().addSublayer(&preview);
        // The angle can change when moving between displays without a resize.
        if let Some(class) = AnyClass::get(c"AVCaptureDeviceRotationCoordinator") {
            let coordinator = unsafe {
                AVCaptureDeviceRotationCoordinator::initWithDevice_previewLayer(
                    msg_send![class, alloc],
                    &camera,
                    Some(&preview),
                )
            };
            unsafe {
                coordinator.addObserver_forKeyPath_options_context(
                    self,
                    preview_angle_key(),
                    NSKeyValueObservingOptions::empty(),
                    ROTATION_CONTEXT,
                );
            }
            *self.ivars().rotation.borrow_mut() = Some(coordinator);
        }
        *self.ivars().preview.borrow_mut() = Some(preview);
        self.rotate_preview();
        *self.ivars().output.borrow_mut() = Some(output);
        Running(session.clone()).start();
        *self.ivars().session.borrow_mut() = Some(session);
    }

    #[allow(deprecated)] // The scene and connection orientation APIs support iOS 15–16.
    fn rotate_preview(&self) {
        use objc2_av_foundation::AVCaptureVideoOrientation;

        let preview = self.ivars().preview.borrow();
        let Some(connection) = preview.as_ref().and_then(|layer| unsafe { layer.connection() }) else { return };
        // AVFoundation delivers preview angle changes on the main queue. Only
        // rotate the preview, leaving the QR metadata output alone.
        unsafe {
            if let Some(coordinator) = self.ivars().rotation.borrow().as_ref() {
                let angle: f64 = msg_send![coordinator, videoRotationAngleForHorizonLevelPreview];
                let supported: Bool = msg_send![&connection, isVideoRotationAngleSupported: angle];
                if supported.as_bool() {
                    let _: () = msg_send![&connection, setVideoRotationAngle: angle];
                    return;
                }
            }
            if let Some(scene) = self.window().and_then(|window| window.windowScene())
                && connection.isVideoOrientationSupported()
            {
                let orientation = match scene.interfaceOrientation() {
                    UIInterfaceOrientation::Portrait => AVCaptureVideoOrientation::Portrait,
                    UIInterfaceOrientation::PortraitUpsideDown => AVCaptureVideoOrientation::PortraitUpsideDown,
                    UIInterfaceOrientation::LandscapeLeft => AVCaptureVideoOrientation::LandscapeLeft,
                    UIInterfaceOrientation::LandscapeRight => AVCaptureVideoOrientation::LandscapeRight,
                    _ => return,
                };
                connection.setVideoOrientation(orientation);
            }
        }
    }

    fn stop(&self) {
        self.ivars().stopped.set(true);
        if let Some(coordinator) = self.ivars().rotation.borrow_mut().take() {
            unsafe {
                coordinator.removeObserver_forKeyPath_context(self, preview_angle_key(), ROTATION_CONTEXT);
            }
        }
        if let Some(output) = self.ivars().output.borrow_mut().take() {
            unsafe { output.setMetadataObjectsDelegate_queue(None, None) };
        }
        if let Some(preview) = self.ivars().preview.borrow_mut().take() {
            preview.removeFromSuperlayer();
        }
        if let Some(session) = self.ivars().session.borrow_mut().take() {
            Running(session).stop();
        }
    }
}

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
