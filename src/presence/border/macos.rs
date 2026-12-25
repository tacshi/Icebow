//! macOS display-edge glow overlay: a borderless, transparent, click-through, capture-excluded
//! `NSWindow` around the main screen.
//!
//! Draws the static concentric perimeter glow once into a layer-backed `NSView` and drives the
//! calm breathing pulse via a GPU-composited `CABasicAnimation` on the layer's `opacity` — zero
//! `NSTimer` ticks and zero CPU wakeups while glowing.

use std::cell::{Cell, RefCell};

use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol},
};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSScreen, NSStatusWindowLevel, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNumber, NSString};

use super::BorderMode;

/// Half-period (fade up / fade down) of the 2.8s calm display-edge perimeter pulse.
const HALF_PERIOD_SECS: f64 = 1.4;
const MIN_OPACITY: f32 = 0.68;
const MAX_OPACITY: f32 = 1.0;
const REDUCED_OPACITY: f32 = 0.78;
const PULSE_KEY: &str = "icebowBorderPulse";

struct ViewIvars {
    mode: Cell<BorderMode>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "IcebowBorderGlowView"]
    #[ivars = ViewIvars]
    struct BorderGlowView;

    unsafe impl NSObjectProtocol for BorderGlowView {}

    impl BorderGlowView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let bounds = self.bounds();
            let (r, g, b) = self.ivars().mode.get().rgb();
            let r = CGFloat::from(r) / 255.0;
            let g = CGFloat::from(g) / 255.0;
            let b = CGFloat::from(b) / 255.0;

            // Layered concentric inset strokes: crisp 2pt outer rim + soft 14pt inward bloom.
            // Drawn once at full base alpha; breathing is animated on the CALayer opacity by GPU.
            const LAYERS: [(CGFloat, CGFloat, CGFloat); 6] = [
                (1.0, 2.2, 0.85),
                (3.0, 2.6, 0.42),
                (5.5, 3.0, 0.24),
                (8.5, 3.4, 0.13),
                (11.5, 3.6, 0.06),
                (14.5, 3.6, 0.025),
            ];
            for (inset, width, base_alpha) in LAYERS {
                let rect = CGRect::new(
                    CGPoint::new(bounds.origin.x + inset, bounds.origin.y + inset),
                    CGSize::new(
                        (bounds.size.width - inset * 2.0).max(0.0),
                        (bounds.size.height - inset * 2.0).max(0.0),
                    ),
                );
                let path = NSBezierPath::bezierPathWithRect(rect);
                path.setLineWidth(width);
                let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, base_alpha);
                color.setStroke();
                path.stroke();
            }
        }
    }
);

impl BorderGlowView {
    fn new(mtm: MainThreadMarker, frame: CGRect, mode: BorderMode) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ViewIvars { mode: Cell::new(mode) });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }

    fn set_mode(&self, mode: BorderMode) {
        self.ivars().mode.set(mode);
        self.setNeedsDisplay(true);
    }

    fn set_pulse(&self, active: bool, reduced_motion: bool) {
        unsafe {
            let layer: *mut AnyObject = msg_send![self, layer];
            if layer.is_null() {
                return;
            }
            let key = NSString::from_str(PULSE_KEY);
            if !active || reduced_motion {
                let _: () = msg_send![layer, removeAnimationForKey: &*key];
                let opacity = if active { REDUCED_OPACITY } else { 1.0 };
                let _: () = msg_send![layer, setOpacity: opacity];
                return;
            }
            let existing: *mut AnyObject = msg_send![layer, animationForKey: &*key];
            if !existing.is_null() {
                return;
            }
            let _: () = msg_send![layer, setOpacity: MAX_OPACITY];
            let Some(anim_cls) = AnyClass::get(c"CABasicAnimation") else {
                let _: () = msg_send![layer, setOpacity: REDUCED_OPACITY];
                return;
            };
            let key_path = NSString::from_str("opacity");
            let anim: *mut AnyObject = msg_send![anim_cls, animationWithKeyPath: &*key_path];
            if anim.is_null() {
                return;
            }
            let from = NSNumber::new_f32(MIN_OPACITY);
            let to = NSNumber::new_f32(MAX_OPACITY);
            let _: () = msg_send![anim, setFromValue: &*from];
            let _: () = msg_send![anim, setToValue: &*to];
            let _: () = msg_send![anim, setDuration: HALF_PERIOD_SECS];
            let _: () = msg_send![anim, setAutoreverses: Bool::YES];
            let _: () = msg_send![anim, setRepeatCount: f32::INFINITY];
            if let Some(tf_cls) = AnyClass::get(c"CAMediaTimingFunction") {
                let ease_name = NSString::from_str("easeInEaseOut");
                let tf: *mut AnyObject = msg_send![tf_cls, functionWithName: &*ease_name];
                if !tf.is_null() {
                    let _: () = msg_send![anim, setTimingFunction: tf];
                }
            }
            let _: () = msg_send![layer, addAnimation: anim, forKey: &*key];
        }
    }
}

struct Overlay {
    window: Retained<NSWindow>,
    view: Retained<BorderGlowView>,
    mode: Option<BorderMode>,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

pub(super) fn update(mode: Option<BorderMode>) {
    if let Some(mtm) = MainThreadMarker::new() {
        apply(mtm, mode);
    } else {
        DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                apply(mtm, mode);
            }
        });
    }
}

fn apply(mtm: MainThreadMarker, mode: Option<BorderMode>) {
    OVERLAY.with(|slot| {
        let mut slot = slot.borrow_mut();
        match mode {
            None => {
                if let Some(overlay) = slot.as_mut() {
                    overlay.view.set_pulse(false, false);
                    overlay.window.orderOut(None);
                    overlay.mode = None;
                }
            }
            Some(mode) => {
                let Some(screen) = NSScreen::mainScreen(mtm) else { return };
                let frame = screen.frame();
                let overlay = slot.get_or_insert_with(|| create_overlay(mtm, frame, mode));
                overlay.window.setFrame_display(frame, false);
                overlay.view.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), frame.size));
                if overlay.mode != Some(mode) {
                    overlay.view.set_mode(mode);
                    overlay.mode = Some(mode);
                }
                overlay.window.orderFrontRegardless();
                let reduced = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
                overlay.view.set_pulse(true, reduced);
            }
        }
    });
}

fn create_overlay(mtm: MainThreadMarker, frame: CGRect, mode: BorderMode) -> Overlay {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc::<NSWindow>(),
            frame,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setIgnoresMouseEvents(true);
    window.setLevel(NSStatusWindowLevel);
    // Exclude from screen capture so agents taking screenshots never see the border glow.
    window.setSharingType(NSWindowSharingType::None);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    let view = BorderGlowView::new(mtm, CGRect::new(CGPoint::new(0.0, 0.0), frame.size), mode);
    window.setContentView(Some(&view));
    Overlay { window, view, mode: Some(mode) }
}
