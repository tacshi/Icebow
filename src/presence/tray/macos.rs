//! macOS menu bar icon (`NSStatusBar` + `NSMenu`) rendering the Icebow mark.

use std::{cell::RefCell, collections::VecDeque};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use icebow_proto::KeepAwake;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSInteger, NSString};

use super::{TrayAction, TrayState, TrayTone, emit};
use crate::presence::app_icon::{Contour, glyph};

struct TargetIvars {
    actions: RefCell<Vec<TrayAction>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IcebowTrayTarget"]
    #[ivars = TargetIvars]
    struct TrayTarget;

    unsafe impl NSObjectProtocol for TrayTarget {}

    impl TrayTarget {
        #[unsafe(method(onMenuItem:))]
        fn on_menu_item(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            if tag < 0 {
                return;
            }
            let action = self.ivars().actions.borrow().get(tag as usize).cloned();
            if let Some(action) = action {
                emit(action);
            }
        }
    }
);

impl TrayTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TargetIvars { actions: RefCell::new(Vec::new()) });
        unsafe { msg_send![super(this), init] }
    }

    fn set_actions(&self, actions: Vec<TrayAction>) {
        *self.ivars().actions.borrow_mut() = actions;
    }
}

/// Bounded ring of retired `TrayTarget` instances so rapid state updates while a menu is open
/// never release the target referenced by the open menu's items.
const MAX_RETIRED_TARGETS: usize = 16;

struct Controller {
    item: Retained<NSStatusItem>,
    target: Retained<TrayTarget>,
    retired_targets: VecDeque<Retained<TrayTarget>>,
    last_tone: Option<TrayTone>,
    last_state: Option<TrayState>,
}

thread_local! {
    static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

fn polygon_path(contours: &[Contour]) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    for contour in contours {
        let Some((&(x0, y0), rest)) = contour.split_first() else { continue };
        path.moveToPoint(CGPoint::new(x0, y0));
        for &(x, y) in rest {
            path.lineToPoint(CGPoint::new(x, y));
        }
        path.closePath();
    }
    path
}

fn mark_image(tone: TrayTone) -> Retained<NSImage> {
    let size = CGSize::new(18.0, 18.0);
    let block = RcBlock::new(move |_rect: CGRect| -> Bool {
        let glyph = glyph(18.0);
        let bow = polygon_path(&glyph.bow);
        let agent = polygon_path(&glyph.agent);
        match tone {
            TrayTone::Idle => {
                NSColor::blackColor().setFill();
                agent.fill();
                bow.fill();
            }
            TrayTone::Offline => {
                NSColor::blackColor().colorWithAlphaComponent(0.38).setFill();
                agent.fill();
                bow.fill();
            }
            TrayTone::Running => {
                NSColor::labelColor().setFill();
                agent.fill();
                // Crisp glacier-cyan legible on both light and dark menu bars.
                NSColor::colorWithSRGBRed_green_blue_alpha(0.15, 0.71, 0.88, 1.0).setFill();
                bow.fill();
            }
            TrayTone::Attention => {
                NSColor::labelColor().setFill();
                agent.fill();
                // Attention amber (#EFC52E).
                NSColor::colorWithSRGBRed_green_blue_alpha(0.937, 0.773, 0.180, 1.0).setFill();
                bow.fill();
            }
        }
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &block);
    image.setTemplate(matches!(tone, TrayTone::Idle | TrayTone::Offline));
    image
}

fn dot_image(attention: bool) -> Retained<NSImage> {
    let size = CGSize::new(10.0, 10.0);
    let block = RcBlock::new(move |_rect: CGRect| -> Bool {
        let dot = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(CGPoint::new(1.5, 1.5), CGSize::new(7.0, 7.0)));
        if attention {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.937, 0.773, 0.180, 1.0).setFill();
        } else {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.65, 0.58, 1.0).setFill();
        }
        dot.fill();
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &block);
    image.setTemplate(false);
    image
}

fn info_item(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            None,
            &NSString::from_str(""),
        )
    };
    item.setEnabled(false);
    item
}

fn action_item(
    mtm: MainThreadMarker,
    target: &TrayTarget,
    actions: &mut Vec<TrayAction>,
    title: &str,
    action: TrayAction,
) -> Retained<NSMenuItem> {
    let tag = actions.len() as NSInteger;
    actions.push(action);
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            Some(sel!(onMenuItem:)),
            &NSString::from_str(""),
        )
    };
    item.setTag(tag);
    let obj: &AnyObject = target;
    unsafe { item.setTarget(Some(obj)) };
    item
}

fn build_menu(mtm: MainThreadMarker, target: &TrayTarget, state: &TrayState) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    let mut actions = Vec::new();

    // 1. Host status header
    menu.addItem(&info_item(mtm, &state.header));

    // 2. Waiting & running sessions (clickable to open directly)
    if !state.sessions.is_empty() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        for session in state.sessions.iter().take(super::MAX_MENU_SESSIONS) {
            let label = format!("{} \u{00b7} {}", session.title, session.detail);
            let item = action_item(
                mtm,
                target,
                &mut actions,
                &label,
                TrayAction::OpenSession { host_home: session.host_home.clone(), id: session.id.clone() },
            );
            item.setImage(Some(&dot_image(session.attention)));
            menu.addItem(&item);
        }
    }

    // 3. Quota glance
    if !state.quotas.is_empty() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&info_item(mtm, &state.labels.quota));
        for quota in &state.quotas {
            let label = format!("{} \u{00b7} {}", quota.name, quota.summary);
            let item =
                action_item(mtm, target, &mut actions, &label, TrayAction::OpenSettings { section: Some("agent") });
            menu.addItem(&item);
        }
    }

    // 4. Keep awake submenu
    if state.has_own_host {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let parent = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(&state.labels.keep_awake_title),
                None,
                &NSString::from_str(""),
            )
        };
        let sub = NSMenu::new(mtm);
        for mode in [KeepAwake::Off, KeepAwake::WhileBusy, KeepAwake::Always] {
            let entry = action_item(
                mtm,
                target,
                &mut actions,
                state.labels.keep_awake_mode(mode),
                TrayAction::SetKeepAwake(mode),
            );
            entry.setState(if state.keep_awake == mode { NSControlStateValueOn } else { NSControlStateValueOff });
            sub.addItem(&entry);
        }
        sub.addItem(&NSMenuItem::separatorItem(mtm));
        let display_entry = if state.keep_awake == KeepAwake::Off {
            info_item(mtm, &state.labels.keep_display_awake)
        } else {
            action_item(
                mtm,
                target,
                &mut actions,
                &state.labels.keep_display_awake,
                TrayAction::SetKeepDisplayAwake(!state.keep_display_awake),
            )
        };
        display_entry.setState(if state.keep_display_awake { NSControlStateValueOn } else { NSControlStateValueOff });
        sub.addItem(&display_entry);
        parent.setSubmenu(Some(&sub));
        menu.addItem(&parent);
    }

    // 5. Core app actions
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&action_item(mtm, target, &mut actions, &state.labels.open_icebow, TrayAction::OpenApp));
    menu.addItem(&action_item(mtm, target, &mut actions, &state.labels.new_session, TrayAction::NewSession));
    menu.addItem(&action_item(
        mtm,
        target,
        &mut actions,
        &state.labels.settings,
        TrayAction::OpenSettings { section: None },
    ));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&action_item(mtm, target, &mut actions, &state.labels.quit_icebow, TrayAction::Quit));

    target.set_actions(actions);
    menu
}

fn apply_on_main(mtm: MainThreadMarker, state: TrayState) {
    CONTROLLER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !state.visible {
            if let Some(controller) = slot.take() {
                NSStatusBar::systemStatusBar().removeStatusItem(&controller.item);
            }
            return;
        }
        let controller = slot.get_or_insert_with(|| {
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(NSVariableStatusItemLength);
            let target = TrayTarget::new(mtm);
            Controller { item, target, retired_targets: VecDeque::new(), last_tone: None, last_state: None }
        });

        if controller.last_state.as_ref() == Some(&state) {
            return;
        }

        if controller.last_tone != Some(state.tone) {
            if let Some(button) = controller.item.button(mtm) {
                button.setImage(Some(&mark_image(state.tone)));
                button.setToolTip(Some(&NSString::from_str(&state.header)));
            }
            controller.last_tone = Some(state.tone);
        } else if let Some(button) = controller.item.button(mtm) {
            button.setToolTip(Some(&NSString::from_str(&state.header)));
        }

        let next_target = TrayTarget::new(mtm);
        let menu = build_menu(mtm, &next_target, &state);
        controller.item.setMenu(Some(&menu));
        let old = std::mem::replace(&mut controller.target, next_target);
        controller.retired_targets.push_back(old);
        while controller.retired_targets.len() > MAX_RETIRED_TARGETS {
            controller.retired_targets.pop_front();
        }
        controller.last_state = Some(state);
    });
}

pub(super) fn update(state: TrayState) {
    if let Some(mtm) = MainThreadMarker::new() {
        apply_on_main(mtm, state);
        return;
    }
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            apply_on_main(mtm, state);
        }
    });
}

pub(super) fn activate_app() {
    let run = |mtm: MainThreadMarker| {
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    };
    if let Some(mtm) = MainThreadMarker::new() {
        run(mtm);
    } else {
        DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                run(mtm);
            }
        });
    }
}

pub(super) fn quit_app() {
    let run = |mtm: MainThreadMarker| {
        NSApplication::sharedApplication(mtm).terminate(None);
    };
    if let Some(mtm) = MainThreadMarker::new() {
        run(mtm);
    } else {
        DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                run(mtm);
            }
        });
    }
}
