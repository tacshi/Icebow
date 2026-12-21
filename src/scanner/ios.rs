use std::{
    cell::{Cell, RefCell},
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
        *self.ivars().preview.borrow_mut() = Some(preview);
        *self.ivars().output.borrow_mut() = Some(output);
        Running(session.clone()).start();
        *self.ivars().session.borrow_mut() = Some(session);
    }

    fn stop(&self) {
        self.ivars().stopped.set(true);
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
