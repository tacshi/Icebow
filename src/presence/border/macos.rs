//! macOS display-edge glow overlay: a borderless, transparent, click-through, capture-excluded
//! `NSWindow` around the main screen.

use std::cell::{Cell, RefCell};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::NSObjectProtocol,
};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSScreen, NSStatusWindowLevel, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::NSTimer;

use super::BorderMode;

/// Breathing period in seconds for the calm display-edge perimeter pulse.
const PERIOD_SECS: f64 = 2.8;
const TICK_SECS: f64 = 1.0 / 30.0;

struct ViewIvars {
    mode: Cell<BorderMode>,
    phase: Cell<f64>,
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

            let reduced = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
            let breath = if reduced {
                0.78
            } else {
                let t = self.ivars().phase.get();
                0.68 + 0.32 * (0.5 + 0.5 * (t * std::f64::consts::TAU / PERIOD_SECS).sin())
            };

            // Layered concentric inset strokes: crisp 2pt outer rim + soft 14pt inward bloom.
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
                let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, base_alpha * breath);
                color.setStroke();
                path.stroke();
            }
        }
    }
);

impl BorderGlowView {
    fn new(mtm: MainThreadMarker, frame: CGRect, mode: BorderMode) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ViewIvars { mode: Cell::new(mode), phase: Cell::new(0.0) });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_mode(&self, mode: BorderMode) {
        self.ivars().mode.set(mode);
        self.setNeedsDisplay(true);
    }

    fn tick(&self, dt: f64) {
        let next = (self.ivars().phase.get() + dt) % PERIOD_SECS;
        self.ivars().phase.set(next);
        self.setNeedsDisplay(true);
    }
}

struct Overlay {
    window: Retained<NSWindow>,
    view: Retained<BorderGlowView>,
    timer: Option<Retained<NSTimer>>,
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
                    if let Some(timer) = overlay.timer.take() {
                        timer.invalidate();
                    }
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
                if reduced {
                    if let Some(timer) = overlay.timer.take() {
                        timer.invalidate();
                    }
                } else if overlay.timer.is_none() {
                    let view_ref = overlay.view.clone();
                    let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                        view_ref.tick(TICK_SECS);
                    });
                    let timer =
                        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(TICK_SECS, true, &block) };
                    overlay.timer = Some(timer);
                }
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
    Overlay { window, view, timer: None, mode: Some(mode) }
}
