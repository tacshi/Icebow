//! Native `window.print()` bridge for Canvas WebViews.
//!
//! `WKWebView` on macOS and iOS (and Android's `WebView`) treat JavaScript's `window.print()` as a
//! no-op. Canvas intercepts `window.print()` on those platforms, marks the calling document with a
//! one-time token, and messages Icebow; this module locates that exact `WKWebView` and presents the
//! native system print sheet (which includes Save as PDF on macOS and AirPrint / PDF share on iOS).
//! Windows (`WebView2`) and Linux (`WebKitGTK`) handle `window.print()` natively.

#[cfg(any(target_os = "macos", target_os = "ios", test))]
use serde_json::Value;

/// Whether the Canvas JS shim should intercept `window.print()` and route it to this module.
pub(super) const INTERCEPT_WINDOW_PRINT: bool =
    cfg!(any(target_os = "macos", target_os = "ios", target_os = "android"));

const MAX_PRINT_TOKEN_LEN: usize = 64;
const MAX_JOB_TITLE_LEN: usize = 120;

#[cfg(any(target_os = "macos", target_os = "ios"))]
const AFTER_PRINT_JS: &str = "try{window.dispatchEvent(new Event('afterprint'));}catch(_){}";

/// Validates a one-time print correlation token coming from the Canvas WebView.
pub(super) fn is_valid_print_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_PRINT_TOKEN_LEN
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Picks a safe, readable print job title (used as the default Save-as-PDF filename on macOS and
/// the AirPrint job name on iOS).
pub(super) fn sanitize_print_job_title(page_title: &str, canvas_title: &str, canvas_id: &str) -> String {
    let pick = [page_title, canvas_title, canvas_id]
        .into_iter()
        .map(str::trim)
        .find(|candidate| !candidate.is_empty())
        .unwrap_or("Canvas");
    let cleaned: String = pick
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "Canvas".to_owned();
    }
    trimmed.chars().take(MAX_JOB_TITLE_LEN).collect()
}

/// Builds the probe script evaluated on candidate WebViews to atomically claim `token`.
#[cfg(any(target_os = "macos", target_os = "ios", test))]
pub(super) fn match_token_script(token: &str) -> String {
    let token_js = serde_json::to_string(&Value::String(token.to_owned()))
        .unwrap_or_else(|_| "\"\"".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!("window.__icebowTakePrintToken?window.__icebowTakePrintToken({token_js}):''")
}

/// Presents the native print dialog for the Canvas WebView that issued `token`.
///
/// Calls `on_unsupported` when the current platform cannot print an embedded WebView directly
/// (currently Android, where Canvas falls back to exporting & sharing a standalone HTML snapshot).
#[allow(unused_variables, reason = "each platform uses only some of the parameters")]
pub(super) fn print_canvas_webview(token: String, title: String, on_unsupported: impl FnOnce()) {
    #[cfg(target_os = "macos")]
    {
        macos::print_webview(token, title);
    }
    #[cfg(target_os = "ios")]
    {
        ios::print_webview(token, title);
    }
    #[cfg(target_os = "android")]
    {
        on_unsupported();
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        cell::{Cell, RefCell},
        collections::HashSet,
        ffi::c_void,
        rc::Rc,
    };

    use block2::RcBlock;
    use dispatch2::{DispatchQueue, MainThreadBound};
    use objc2::{
        DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, Sel},
        sel,
    };
    use objc2_app_kit::{NSApplication, NSView, NSWindow};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::NSString;

    use super::{AFTER_PRINT_JS, match_token_script};

    /// `NSPrintPanelOptions` flags to expose Paper Size, Orientation, and Scaling in the print
    /// sheet alongside WebKit's default options (so A5/A4 flyers can choose exact paper sizes).
    const PRINT_PANEL_EXTRA_OPTIONS: usize = 0x04 | 0x08 | 0x10;

    thread_local! {
        static ACTIVE_DELEGATES: RefCell<Vec<Retained<PrintDelegate>>> = const { RefCell::new(Vec::new()) };
    }

    struct PrintDelegateIvars {
        web: Retained<NSView>,
        finished: Cell<bool>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "IcebowCanvasPrintDelegate"]
        #[ivars = PrintDelegateIvars]
        struct PrintDelegate;

        unsafe impl NSObjectProtocol for PrintDelegate {}

        impl PrintDelegate {
            #[unsafe(method(printOperationDidRun:success:contextInfo:))]
            fn did_run(&self, _op: &AnyObject, _success: Bool, _context_info: *mut c_void) {
                if self.ivars().finished.replace(true) {
                    return;
                }
                dispatch_after_print(&self.ivars().web);
                let self_ptr = self as *const Self as usize;
                let removed = ACTIVE_DELEGATES.with(|slot| {
                    let mut list = slot.borrow_mut();
                    list.iter()
                        .position(|item| Retained::as_ptr(item) as usize == self_ptr)
                        .map(|index| list.remove(index))
                });
                if let Some(delegate) = removed
                    && let Some(mtm) = MainThreadMarker::new()
                {
                    let held = MainThreadBound::new(delegate, mtm);
                    DispatchQueue::main().exec_async(move || {
                        let mtm = MainThreadMarker::new().expect("main queue");
                        drop(held.into_inner(mtm));
                    });
                }
            }
        }
    );

    impl PrintDelegate {
        fn new(mtm: MainThreadMarker, web: Retained<NSView>) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(PrintDelegateIvars { web, finished: Cell::new(false) });
            // SAFETY: NSObject's designated initializer.
            unsafe { msg_send![super(this), init] }
        }
    }

    pub(super) fn print_webview(token: String, title: String) {
        if let Some(mtm) = MainThreadMarker::new() {
            probe_and_print(mtm, token, title);
        } else {
            DispatchQueue::main().exec_async(move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    probe_and_print(mtm, token, title);
                }
            });
        }
    }

    fn probe_and_print(mtm: MainThreadMarker, token: String, title: String) {
        let Some(wk_class) = AnyClass::get(c"WKWebView") else {
            return;
        };
        let candidates = collect_all_wk_webviews(mtm, wk_class);
        if candidates.is_empty() {
            return;
        }
        let probe_script = match_token_script(&token);
        let claimed = Rc::new(Cell::new(false));
        let title = Rc::new(title);

        for candidate in candidates {
            let claimed = Rc::clone(&claimed);
            let title = Rc::clone(&title);
            let web = candidate.clone();
            let done = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
                if !error.is_null() || claimed.get() {
                    return;
                }
                // SAFETY: WebKit lends `result` for the duration of the main-thread callback.
                let matched = unsafe { result.as_ref() }
                    .and_then(|obj| obj.downcast_ref::<NSString>())
                    .is_some_and(|text| text.to_string() == "match");
                if matched
                    && !claimed.replace(true)
                    && let Some(mtm) = MainThreadMarker::new()
                {
                    run_print_operation(mtm, &web, &title);
                }
            });
            // SAFETY: `WKWebView::evaluateJavaScript:completionHandler:` runs on the main thread
            // and copies the completion block.
            unsafe {
                let _: () = msg_send![
                    &candidate,
                    evaluateJavaScript: &*NSString::from_str(&probe_script),
                    completionHandler: &*done
                ];
            }
        }
    }

    fn collect_all_wk_webviews(mtm: MainThreadMarker, wk_class: &AnyClass) -> Vec<Retained<NSView>> {
        let app = NSApplication::sharedApplication(mtm);
        let mut windows: Vec<Retained<NSWindow>> = Vec::new();
        let mut seen = HashSet::new();
        let mut push_window = |win: Retained<NSWindow>| {
            if seen.insert(Retained::as_ptr(&win) as usize) {
                windows.push(win);
            }
        };
        if let Some(key) = app.keyWindow() {
            push_window(key);
        }
        if let Some(main) = app.mainWindow() {
            push_window(main);
        }
        for win in app.windows() {
            push_window(win);
        }

        let mut out = Vec::new();
        for win in windows {
            if let Some(content) = win.contentView() {
                collect_wk_subviews(&content, wk_class, &mut out);
            }
        }
        out
    }

    fn collect_wk_subviews(view: &NSView, wk_class: &AnyClass, out: &mut Vec<Retained<NSView>>) {
        // SAFETY: `isKindOfClass:` is standard NSObject introspection.
        let is_wk: Bool = unsafe { msg_send![view, isKindOfClass: wk_class] };
        if is_wk.as_bool() {
            // SAFETY: `view` is a live `NSView` owned by AppKit's view hierarchy.
            if let Some(retained) = unsafe { Retained::retain(view as *const NSView as *mut NSView) } {
                out.push(retained);
            }
            return;
        }
        for subview in view.subviews() {
            collect_wk_subviews(&subview, wk_class, out);
        }
    }

    fn run_print_operation(mtm: MainThreadMarker, web: &Retained<NSView>, title: &str) {
        let Some(print_info_cls) = AnyClass::get(c"NSPrintInfo") else {
            dispatch_after_print(web);
            return;
        };
        // SAFETY: WebKit's macOS 11+ `printOperationWithPrintInfo:` and AppKit's `NSPrintInfo` /
        // `NSPrintOperation` APIs, invoked on the main thread.
        unsafe {
            let supports: Bool = msg_send![web, respondsToSelector: sel!(printOperationWithPrintInfo:)];
            if !supports.as_bool() {
                dispatch_after_print(web);
                return;
            }
            let shared: Retained<AnyObject> = msg_send![print_info_cls, sharedPrintInfo];
            let print_info: Retained<AnyObject> = msg_send![&shared, copy];
            let op: Option<Retained<AnyObject>> = msg_send![web, printOperationWithPrintInfo: &*print_info];
            let Some(op) = op else {
                dispatch_after_print(web);
                return;
            };

            // WebKit's internal `WKPrintingView` can start with an empty frame, triggering an
            // AppKit frame assertion or blank output unless initialized before pagination.
            let op_view: Option<Retained<NSView>> = msg_send![&op, view];
            if let Some(op_view) = op_view {
                let paper_size: CGSize = msg_send![&print_info, paperSize];
                let frame = if paper_size.width > 0.0 && paper_size.height > 0.0 {
                    CGRect::new(CGPoint::ZERO, paper_size)
                } else {
                    web.bounds()
                };
                op_view.setFrame(frame);
            }

            if !title.is_empty() {
                let _: () = msg_send![&op, setJobTitle: &*NSString::from_str(title)];
            }
            let _: () = msg_send![&op, setShowsPrintPanel: Bool::YES];
            let _: () = msg_send![&op, setShowsProgressPanel: Bool::YES];

            let panel: Option<Retained<AnyObject>> = msg_send![&op, printPanel];
            if let Some(panel) = panel {
                let current: usize = msg_send![&panel, options];
                let _: () = msg_send![&panel, setOptions: current | PRINT_PANEL_EXTRA_OPTIONS];
            }

            if let Some(window) = web.window() {
                let attached: Option<Retained<AnyObject>> = msg_send![&window, attachedSheet];
                if attached.is_some() {
                    dispatch_after_print(web);
                    return;
                }
                let delegate = PrintDelegate::new(mtm, web.clone());
                ACTIVE_DELEGATES.with(|slot| slot.borrow_mut().push(delegate.clone()));
                let did_run: Option<Sel> = Some(sel!(printOperationDidRun:success:contextInfo:));
                let _: () = msg_send![
                    &op,
                    runOperationModalForWindow: &*window,
                    delegate: &*delegate,
                    didRunSelector: did_run,
                    contextInfo: std::ptr::null_mut::<c_void>()
                ];
            } else {
                let _: Bool = msg_send![&op, runOperation];
                dispatch_after_print(web);
            }
        }
    }

    fn dispatch_after_print(web: &NSView) {
        let script = NSString::from_str(AFTER_PRINT_JS);
        // SAFETY: `evaluateJavaScript:completionHandler:` with null completion handler.
        unsafe {
            let _: () = msg_send![web, evaluateJavaScript: &*script, completionHandler: std::ptr::null::<AnyObject>()];
        }
    }
}

#[cfg(target_os = "ios")]
mod ios {
    use std::{cell::Cell, rc::Rc};

    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::{
        MainThreadMarker, msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Bool},
        sel,
    };
    use objc2_foundation::{NSArray, NSSet, NSString};
    use objc2_ui_kit::{UIApplication, UIView};

    use super::{AFTER_PRINT_JS, match_token_script};

    pub(super) fn print_webview(token: String, title: String) {
        if let Some(mtm) = MainThreadMarker::new() {
            probe_and_print(mtm, token, title);
        } else {
            DispatchQueue::main().exec_async(move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    probe_and_print(mtm, token, title);
                }
            });
        }
    }

    fn probe_and_print(mtm: MainThreadMarker, token: String, title: String) {
        let Some(wk_class) = AnyClass::get(c"WKWebView") else {
            return;
        };
        let candidates = collect_all_wk_webviews(mtm, wk_class);
        if candidates.is_empty() {
            return;
        }
        let probe_script = match_token_script(&token);
        let claimed = Rc::new(Cell::new(false));
        let title = Rc::new(title);

        for candidate in candidates {
            let claimed = Rc::clone(&claimed);
            let title = Rc::clone(&title);
            let web = candidate.clone();
            let done = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
                if !error.is_null() || claimed.get() {
                    return;
                }
                // SAFETY: WebKit lends `result` for the duration of the main-thread callback.
                let matched = unsafe { result.as_ref() }
                    .and_then(|obj| obj.downcast_ref::<NSString>())
                    .is_some_and(|text| text.to_string() == "match");
                if matched && !claimed.replace(true) {
                    present_print_controller(&web, &title);
                }
            });
            // SAFETY: `WKWebView::evaluateJavaScript:completionHandler:` on the main thread.
            unsafe {
                let _: () = msg_send![
                    &candidate,
                    evaluateJavaScript: &*NSString::from_str(&probe_script),
                    completionHandler: &*done
                ];
            }
        }
    }

    fn collect_all_wk_webviews(mtm: MainThreadMarker, wk_class: &AnyClass) -> Vec<Retained<UIView>> {
        let app = UIApplication::sharedApplication(mtm);
        let mut out = Vec::new();
        // SAFETY: `UIApplication::connectedScenes` and `UIWindowScene::windows` on the main thread.
        unsafe {
            let scenes: Retained<NSSet<AnyObject>> = msg_send![&app, connectedScenes];
            for scene in scenes.iter() {
                let has_windows: Bool = msg_send![&scene, respondsToSelector: sel!(windows)];
                if !has_windows.as_bool() {
                    continue;
                }
                let windows: Retained<NSArray<UIView>> = msg_send![&scene, windows];
                for window in windows.iter() {
                    collect_wk_subviews(&window, wk_class, &mut out);
                }
            }
        }
        out
    }

    fn collect_wk_subviews(view: &UIView, wk_class: &AnyClass, out: &mut Vec<Retained<UIView>>) {
        // SAFETY: standard NSObject introspection.
        let is_wk: Bool = unsafe { msg_send![view, isKindOfClass: wk_class] };
        if is_wk.as_bool() {
            // SAFETY: `view` is a live `UIView` owned by UIKit's view hierarchy.
            if let Some(retained) = unsafe { Retained::retain(view as *const UIView as *mut UIView) } {
                out.push(retained);
            }
            return;
        }
        for subview in view.subviews().iter() {
            collect_wk_subviews(&subview, wk_class, out);
        }
    }

    fn present_print_controller(web: &Retained<UIView>, title: &str) {
        let Some(ctrl_cls) = AnyClass::get(c"UIPrintInteractionController") else {
            dispatch_after_print(web);
            return;
        };
        let Some(info_cls) = AnyClass::get(c"UIPrintInfo") else {
            dispatch_after_print(web);
            return;
        };
        // SAFETY: UIKit's `UIPrintInteractionController` and `WKWebView::viewPrintFormatter` on
        // the main thread.
        unsafe {
            let available: Bool = msg_send![ctrl_cls, isPrintingAvailable];
            if !available.as_bool() {
                dispatch_after_print(web);
                return;
            }
            let ctrl: Retained<AnyObject> = msg_send![ctrl_cls, sharedPrintController];
            let info: Retained<AnyObject> = msg_send![info_cls, printInfo];
            let _: () = msg_send![&info, setOutputType: 0isize];
            if !title.is_empty() {
                let _: () = msg_send![&info, setJobName: &*NSString::from_str(title)];
            }
            let formatter: Retained<AnyObject> = msg_send![web, viewPrintFormatter];
            let _: () = msg_send![&ctrl, setPrintInfo: &*info];
            let _: () = msg_send![&ctrl, setPrintFormatter: &*formatter];

            let web_for_done = web.clone();
            let completion = RcBlock::new(move |_ctrl: *mut AnyObject, _completed: Bool, _error: *mut AnyObject| {
                dispatch_after_print(&web_for_done);
            });

            let is_pad = AnyClass::get(c"UIDevice").is_some_and(|dev_cls| {
                let device: Retained<AnyObject> = msg_send![dev_cls, currentDevice];
                let idiom: isize = msg_send![&device, userInterfaceIdiom];
                idiom == 1
            });
            if is_pad {
                let _: Bool = msg_send![
                    &ctrl,
                    presentFromRect: web.bounds(),
                    inView: &**web,
                    animated: Bool::YES,
                    completionHandler: &*completion
                ];
            } else {
                let _: Bool = msg_send![&ctrl, presentAnimated: Bool::YES, completionHandler: &*completion];
            }
        }
    }

    fn dispatch_after_print(web: &UIView) {
        let script = NSString::from_str(AFTER_PRINT_JS);
        // SAFETY: `evaluateJavaScript:completionHandler:` with null completion handler.
        unsafe {
            let _: () = msg_send![web, evaluateJavaScript: &*script, completionHandler: std::ptr::null::<AnyObject>()];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_print_tokens_strictly() {
        assert!(is_valid_print_token("p1_abc123"));
        assert!(is_valid_print_token("icebow-print-42"));
        assert!(!is_valid_print_token(""));
        assert!(!is_valid_print_token("bad token"));
        assert!(!is_valid_print_token("bad\"quote"));
        assert!(!is_valid_print_token(&"a".repeat(MAX_PRINT_TOKEN_LEN + 1)));
    }

    #[test]
    fn sanitizes_print_job_titles_with_fallbacks() {
        assert_eq!(sanitize_print_job_title("Soflover · A5 flyer", "Fallback", "flyer"), "Soflover · A5 flyer");
        assert_eq!(sanitize_print_job_title("   \n\t ", "Soflover\nFlyer", "flyer"), "Soflover Flyer");
        assert_eq!(sanitize_print_job_title("", "", "a5-flyer"), "a5-flyer");
        assert_eq!(sanitize_print_job_title("", "", ""), "Canvas");
        let long = "x".repeat(MAX_JOB_TITLE_LEN + 25);
        assert_eq!(sanitize_print_job_title(&long, "", "").chars().count(), MAX_JOB_TITLE_LEN);
    }

    #[test]
    fn match_token_script_escapes_special_characters() {
        let script = match_token_script(r#"p1"</script>"#);
        assert!(script.starts_with("window.__icebowTakePrintToken?window.__icebowTakePrintToken("));
        assert!(!script.contains("</script>"));
        assert!(script.contains("\\u003c/script\\u003e"));
    }
}
