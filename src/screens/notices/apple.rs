use crate::i18n::tr_string;
use std::{
    path::PathBuf,
    sync::{
        Mutex, Once, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use block2::RcBlock;
use icebow_proto::{
    Call, SessionId,
    notice::{ANSWERED_HERE, Opens},
};
use nsh_core::notifications::Notification;
use nsh_platform_apple::notifications::{
    ForeignNotification, ForeignNotificationHandler, Presentation, set_default_thread_id, set_foreign_handler,
};
use objc2::{
    MainThreadMarker, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSSet, NSString, NSURL};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{ALLOW, Answers, DENY, Heard, Of, constant_time_eq_hex, local_notice_token, picture};

const ALLOWS: &str = "dev.icebow.app.allow";
const DENIES: &str = "dev.icebow.app.deny";
const GROUP_THREAD_ID: &str = "icebow";
const UNLOCKED: usize = 1;
const DESTRUCTIVE: usize = 2;
const KEYS: [&str; 6] = ["home", "session", "request", "allow", "deny", "icebow_local"];

fn is_verified_local_notice(user_info: &serde_json::Value) -> bool {
    if user_info.get("aps").is_some() {
        return false;
    }
    let Some(given) = user_info.get("icebow_local").and_then(|v| v.as_str()) else {
        return false;
    };
    constant_time_eq_hex(given, local_notice_token())
}

/// Where what the person does with a notice goes: to the sessions screen once it is made, and
/// kept for it until then.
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

/// Hears what is done with notices from now on. It runs where Icebow's UI set is made, before the
/// app launches, so a notice that starts the app is heard too, and its answer given with no screen
/// made.
pub(super) fn hear() {
    static HEARING: Once = Once::new();
    set_default_thread_id(GROUP_THREAD_ID);
    if MainThreadMarker::new().is_none() {
        return;
    }
    HEARING.call_once(|| {
        set_foreign_handler(Hears);
        register_categories();
    });
}

/// What the person did with notices, for the sessions screen: what they did before it was made,
/// then what they do; and where to tell it more.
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

struct Hears;

fn answers_of(user_info: &serde_json::Value) -> Option<Answers> {
    if !is_verified_local_notice(user_info) {
        return None;
    }
    let field = |key: &str| user_info[key].as_str().map(str::to_owned);
    Some(Answers {
        home: field("home")?.into(),
        session: SessionId(field("session")?),
        request: field("request")?,
        allow: field("allow")?,
        deny: field("deny")?,
    })
}

fn pressed_heard(user_info: &serde_json::Value) -> Option<Heard> {
    match (Opens::read(user_info), answers_of(user_info)) {
        (Some(Opens::Session { host, session, .. }), _) => Some(Heard::Open { of: Of::Host(host), session }),
        (Some(Opens::Screen { host }), _) => Some(Heard::Look { of: Of::Host(host) }),
        (Some(Opens::Rex { host }), _) => Some(Heard::Rex { of: Of::Host(host) }),
        (Some(Opens::App { .. }), _) => Some(Heard::Reveal),
        (None, Some(answers)) => Some(Heard::Open { of: Of::Home(answers.home), session: answers.session }),
        (None, None) => None,
    }
}

impl ForeignNotificationHandler for Hears {
    /// A notice a host pushed shows nothing while Icebow is in front, where its news shows already.
    fn presentation(&self, notification: &ForeignNotification) -> Presentation {
        let is_remote_push =
            notification.user_info.get("aps").is_some() || Opens::read(&notification.user_info).is_some();
        let shown = !is_remote_push;
        Presentation::default().banner(shown).list(shown).sound(shown).badge(shown)
    }

    fn pressed(&self, notification: &ForeignNotification) {
        if let Some(heard) = pressed_heard(&notification.user_info) {
            tell(heard);
        }
    }

    /// Gives the answer of the button pressed to the host, which a notice it pushed names by its id
    /// and one this device showed by the folder it keeps the host in. It runs outside NSH's engine.
    fn answered(&self, notification: &ForeignNotification, action: &str) {
        type Home = Box<dyn Fn() -> Option<std::path::PathBuf> + Send>;
        let asked = match Opens::read(&notification.user_info) {
            #[cfg(not(target_os = "ios"))]
            Some(Opens::Session { session, answers: Some(_), .. }) => {
                log::warn!("notices: rejected pushed interactive action on macOS for {}", session.0);
                return;
            }
            #[cfg(target_os = "ios")]
            Some(Opens::Session { host, session, answers: Some(answers) }) => {
                if !super::push_token::verify_pushed_answers(
                    &host,
                    &session,
                    &answers,
                    notification.user_info["verified"].as_str(),
                ) {
                    log::warn!("notices: rejected unverified interactive push action for {}", session.0);
                    return;
                }
                let home: Home = Box::new(move || crate::desk::home_of(&host));
                Some((home, session, answers.request, answers.allow, answers.deny))
            }
            Some(_) => None,
            None => answers_of(&notification.user_info).map(|asked| {
                let home: Home = Box::new(move || Some(asked.home.clone()));
                (home, asked.session, asked.request, asked.allow, asked.deny)
            }),
        };
        let Some((home, session, request, allow, deny)) = asked else { return };
        let choice = match action {
            ALLOWS => allow,
            DENIES => deny,
            _ => return,
        };
        super::answer::give(
            home,
            Call::Choose { session, request, choice, override_agent: None, override_chosen: Vec::new() },
            || {
                let says = tr_string("app.notices_android.icebow_could_not_reach_your_computer_ope");
                let title = tr_string("app.notices_android.your_answer_did_not_get_through");
                post("unanswered", &title, &says, None, |_| {});
            },
        );
    }
}

fn register_categories() {
    let (Some(center), Some(action), Some(category)) =
        (center(), AnyClass::get(c"UNNotificationAction"), AnyClass::get(c"UNNotificationCategory"))
    else {
        return;
    };
    unsafe {
        let allow: Retained<AnyObject> = msg_send![action, actionWithIdentifier: &*text(ALLOWS), title: &*text(&tr_string(ALLOW)), options: UNLOCKED];
        let deny: Retained<AnyObject> = msg_send![
            action,
            actionWithIdentifier: &*text(DENIES),
            title: &*text(&tr_string(DENY)),
            options: UNLOCKED | DESTRUCTIVE
        ];
        let actions = NSArray::<AnyObject>::from_retained_slice(&[allow, deny]);
        let intents = NSArray::<NSString>::new();
        let asks: Retained<AnyObject> = msg_send![
            category,
            categoryWithIdentifier: &*text(ANSWERED_HERE),
            actions: &*actions,
            intentIdentifiers: &*intents,
            options: 0_usize
        ];
        let () = msg_send![&*center, setNotificationCategories: &*NSSet::<AnyObject>::from_retained_slice(&[asks])];
    }
}

fn center() -> Option<Retained<AnyObject>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    let class = AnyClass::get(c"UNUserNotificationCenter")?;
    Some(unsafe { msg_send![class, currentNotificationCenter] })
}

fn text(words: &str) -> Retained<NSString> {
    NSString::from_str(words)
}

fn dress_ask(content: &AnyObject, answers: &Answers) {
    let home = answers.home.to_string_lossy();
    let values =
        [home.as_ref(), &answers.session.0, &answers.request, &answers.allow, &answers.deny, local_notice_token()];
    let (keys, values): (Vec<Retained<NSString>>, Vec<Retained<NSString>>) =
        KEYS.iter().zip(values).map(|(key, value)| (text(key), text(value))).unzip();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let values: Vec<&AnyObject> = values.iter().map(|value| value.as_ref()).collect();
    let info = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
    // SAFETY: documented properties of `UNMutableNotificationContent`.
    unsafe {
        let () = msg_send![content, setCategoryIdentifier: &*text(ANSWERED_HERE)];
        let () = msg_send![content, setUserInfo: &*info];
    }
}

pub(super) fn ask(notice: &Notification, answers: &Answers) -> bool {
    post(&notice.id, &notice.title, &notice.body, picture(notice), |content| dress_ask(content, answers))
}

/// The PNG `picture` as an attachment, which shows as a thumbnail beside a notice's words, and its
/// file, which the system takes for its own as it shows the notice.
fn attached(picture: &[u8]) -> Result<(Retained<AnyObject>, PathBuf), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let class = AnyClass::get(c"UNNotificationAttachment").ok_or("there are no attachments here")?;
    let name = format!("icebow-notice-{}-{}.png", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let file = std::env::temp_dir().join(name);
    std::fs::write(&file, picture).map_err(|why| why.to_string())?;
    let url = NSURL::fileURLWithPath(&text(&file.to_string_lossy()));
    let options: Option<&NSDictionary> = None;
    // SAFETY: a documented factory method, which makes an identifier itself when given an empty one.
    let made: Result<Retained<AnyObject>, Retained<NSError>> =
        unsafe { msg_send![class, attachmentWithIdentifier: &*text(""), URL: &*url, options: options, error: _] };
    made.map(|attachment| (attachment, file.clone())).map_err(|why| {
        drop(std::fs::remove_file(&file));
        why.localizedDescription().to_string()
    })
}

/// A notice's request, and the same with a picture beside its words and the picture's file.
struct Requests {
    plain: Retained<AnyObject>,
    pictured: Option<(Retained<AnyObject>, PathBuf)>,
}

/// The requests of a notice with what `dress` adds to its content; none where the system has no notices.
fn requests(
    id: &str,
    title: &str,
    body: &str,
    picture: Option<&[u8]>,
    dress: impl FnOnce(&AnyObject),
) -> Option<Requests> {
    let content = AnyClass::get(c"UNMutableNotificationContent")?;
    let request = AnyClass::get(c"UNNotificationRequest")?;
    let sound = AnyClass::get(c"UNNotificationSound")?;
    // SAFETY: documented factory methods and properties of the UserNotifications framework, which
    // its classes being there has loaded.
    let content: Retained<AnyObject> = unsafe {
        let content: Retained<AnyObject> = msg_send![content, new];
        let () = msg_send![&*content, setTitle: &*text(title)];
        let () = msg_send![&*content, setBody: &*text(body)];
        let () = msg_send![&*content, setThreadIdentifier: &*text(GROUP_THREAD_ID)];
        let sound: Retained<AnyObject> = msg_send![sound, defaultSound];
        let () = msg_send![&*content, setSound: &*sound];
        content
    };
    dress(&content);
    let asks = || -> Retained<AnyObject> {
        let trigger: Option<&AnyObject> = None;
        // SAFETY: a documented factory method. The request copies the content as it is now.
        unsafe { msg_send![request, requestWithIdentifier: &*text(id), content: &*content, trigger: trigger] }
    };
    let plain = asks();
    let pictured = picture.and_then(|picture| {
        let (attachment, file) = attached(picture)
            .inspect_err(|why| log::warn!("notices: a request shows without its picture: {why}"))
            .ok()?;
        // SAFETY: a documented property, which takes an array of attachments.
        let () = unsafe { msg_send![&*content, setAttachments: &*NSArray::from_retained_slice(&[attachment])] };
        Some((asks(), file))
    });
    Some(Requests { plain, pictured })
}

/// Asks `center` to show the notice of `request`, then tells `then` whether it took it.
fn add(center: &AnyObject, request: &AnyObject, then: impl Fn(bool) + 'static) {
    let done = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: null, or an error that lives as long as this call.
        let refused = unsafe { error.as_ref() };
        if let Some(why) = refused {
            log::warn!("notices: a request was not shown: {}", why.localizedDescription());
        }
        then(refused.is_none());
    });
    // SAFETY: a documented method, for any thread. It keeps the block and calls it once, on a thread
    // of its own: all `then` may hold of the framework is the center and a request, which never changes.
    unsafe { msg_send![center, addNotificationRequest: request, withCompletionHandler: &*done] }
}

/// Shows a notice of the app's own, not through NSH, with `picture` beside its words and what
/// `dress` adds to its content.
fn post(id: &str, title: &str, body: &str, picture: Option<&[u8]>, dress: impl FnOnce(&AnyObject)) -> bool {
    let Some(center) = center() else { return false };
    let Some(Requests { plain, pictured }) = requests(id, title, body, picture, dress) else { return false };
    let Some((pictured, file)) = pictured else {
        add(&center, &plain, |_| {});
        return true;
    };
    let again = center.clone();
    add(&center, &pictured, move |shown| {
        // The system moved it away, unless it refused the notice, which it may for the picture.
        drop(std::fs::remove_file(&file));
        if !shown {
            add(&again, &plain, |_| {});
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use icebow_proto::HostId;
    use serde_json::json;

    use super::*;

    const RTLD_LAZY: i32 = 1;

    unsafe extern "C" {
        fn dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut std::ffi::c_void;
    }

    fn load_user_notifications_framework() {
        let framework = c"/System/Library/Frameworks/UserNotifications.framework/UserNotifications";
        // SAFETY: a path that ends in a nul, of a system framework the app itself has through NSH.
        assert!(!unsafe { dlopen(framework.as_ptr(), RTLD_LAZY) }.is_null());
    }

    fn thread_identifier(request: &AnyObject) -> String {
        // SAFETY: documented properties of `UNNotificationRequest` and `UNNotificationContent`.
        unsafe {
            let content: Retained<AnyObject> = msg_send![request, content];
            let thread: Retained<NSString> = msg_send![&*content, threadIdentifier];
            thread.to_string()
        }
    }

    #[test]
    fn a_projects_logo_goes_with_its_notice_as_a_file_of_its_own() {
        let logo = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let notice = Notification::new("session:w12:/Users/ada", "Tides", "Needs you");
        assert_eq!(picture(&notice.clone().icon(String::new())), None);
        let notice = notice.icon(logo.to_owned());
        assert!(picture(&notice).unwrap().starts_with(b"\x89PNG"));

        load_user_notifications_framework();
        let Requests { plain, pictured } = requests("n1", "Tides", "Needs you", picture(&notice), |_| {}).unwrap();
        let (pictured, file) = pictured.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), picture(&notice).unwrap());
        std::fs::remove_file(file).unwrap();
        // What is asked for if the system refuses the picture has none.
        let attachments = |request: &AnyObject| -> usize {
            // SAFETY: documented properties of a request and its content.
            unsafe {
                let content: Retained<AnyObject> = msg_send![request, content];
                let attachments: Retained<NSArray> = msg_send![&*content, attachments];
                attachments.count()
            }
        };
        assert_eq!((attachments(&plain), attachments(&pictured)), (0, 1));
    }

    #[test]
    fn requests_group_all_notices_under_the_shared_icebow_thread() {
        load_user_notifications_framework();
        let plain = requests("unanswered", "Icebow", "Could not reach your computer.", None, |_| {}).unwrap().plain;
        assert_eq!(thread_identifier(&plain), "icebow");

        let answers_a = Answers {
            home: PathBuf::from("/Users/ada/.icebow/hosts/studio"),
            session: SessionId("w12".into()),
            request: "r1".into(),
            allow: "allow_once".into(),
            deny: "reject".into(),
        };
        let answers_b = Answers {
            home: PathBuf::from("/Users/ada/.icebow/hosts/studio"),
            session: SessionId("w99".into()),
            request: "r2".into(),
            allow: "allow_once".into(),
            deny: "reject".into(),
        };
        let ask_a = requests("session:w12:/Users/ada", "Tides", "Allow command?", None, |c| dress_ask(c, &answers_a))
            .unwrap()
            .plain;
        let ask_b = requests("session:w99:/Users/ada", "Orbit", "Allow edit?", None, |c| dress_ask(c, &answers_b))
            .unwrap()
            .plain;
        assert_eq!(thread_identifier(&ask_a), "icebow");
        assert_eq!(thread_identifier(&ask_b), "icebow");
        let category_and_session = |request: &AnyObject| -> (String, String) {
            // SAFETY: documented properties of `UNNotificationRequest` and `UNNotificationContent`.
            unsafe {
                let content: Retained<AnyObject> = msg_send![request, content];
                let category: Retained<NSString> = msg_send![&*content, categoryIdentifier];
                let info: Retained<NSDictionary> = msg_send![&*content, userInfo];
                let session: Retained<NSString> = msg_send![&*info, objectForKey: &*text("session")];
                (category.to_string(), session.to_string())
            }
        };
        assert_eq!(category_and_session(&ask_a), (ANSWERED_HERE.to_owned(), "w12".to_owned()));
        assert_eq!(category_and_session(&ask_b), (ANSWERED_HERE.to_owned(), "w99".to_owned()));
    }

    #[test]
    fn ordinary_nsh_local_notices_use_the_shared_icebow_thread() {
        load_user_notifications_framework();
        hear();
        let notices = [
            Notification::new("session:w12:/Users/ada", "Tides", "Done"),
            Notification::new("screen:/Users/ada", "RockyMac", "Unlock to continue"),
            Notification::new("plugin:linear:6:eng-41:/Users/ada", "Linear", "Assigned"),
        ];
        for notice in notices {
            let request = nsh_platform_apple::notifications::build_request(&notice, None).unwrap();
            assert_eq!(thread_identifier(&request), "icebow");
            // SAFETY: documented properties of `UNNotificationRequest` and `UNNotificationContent`.
            unsafe {
                let id: Retained<NSString> = msg_send![&*request, identifier];
                assert_eq!(id.to_string(), notice.id);
                let content: Retained<AnyObject> = msg_send![&*request, content];
                let info: Retained<NSDictionary> = msg_send![&*content, userInfo];
                let marker: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*text("nsh")];
                assert!(marker.is_some(), "NSH own-notification marker must be preserved");
            }
        }
    }

    #[test]
    fn screen_and_rex_push_presses_route_to_distinct_targets() {
        let host = HostId("h1".into());
        assert_eq!(
            pressed_heard(&json!({ "opens": "screen", "host": "h1", "aps": {} })),
            Some(Heard::Look { of: Of::Host(host.clone()) })
        );
        assert_eq!(
            pressed_heard(&json!({ "opens": "rex", "host": "h1", "aps": {} })),
            Some(Heard::Rex { of: Of::Host(host.clone()) })
        );
        assert_eq!(
            pressed_heard(&json!({ "opens": "session", "host": "h1", "session": "w7", "aps": {} })),
            Some(Heard::Open { of: Of::Host(host), session: SessionId("w7".into()) })
        );
        assert_eq!(pressed_heard(&json!({ "opens": "app", "host": "h1", "aps": {} })), Some(Heard::Reveal));
    }
}
