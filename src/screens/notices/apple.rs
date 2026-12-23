use crate::i18n::tr_string;
use std::sync::{Mutex, Once, OnceLock, PoisonError};

use block2::RcBlock;
use icebow_proto::{
    Call, SessionId,
    notice::{ANSWERED_HERE, Opens},
};
use nsh_core::notifications::Notification;
use nsh_platform_apple::notifications::{
    ForeignNotification, ForeignNotificationHandler, Presentation, set_foreign_handler,
};
use objc2::{
    MainThreadMarker, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSSet, NSString};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{ALLOW, Answers, DENY, Heard, Of, constant_time_eq_hex, local_notice_token};

const ALLOWS: &str = "dev.icebow.app.allow";
const DENIES: &str = "dev.icebow.app.deny";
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
                post("unanswered", &tr_string("app.notices_android.your_answer_did_not_get_through"), &says, |_| {});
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

pub(super) fn ask(notice: &Notification, answers: &Answers) -> bool {
    let home = answers.home.to_string_lossy();
    let values =
        [home.as_ref(), &answers.session.0, &answers.request, &answers.allow, &answers.deny, local_notice_token()];
    let (keys, values): (Vec<Retained<NSString>>, Vec<Retained<NSString>>) =
        KEYS.iter().zip(values).map(|(key, value)| (text(key), text(value))).unzip();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let values: Vec<&AnyObject> = values.iter().map(|value| value.as_ref()).collect();
    let info = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
    post(&notice.id, &notice.title, &notice.body, |content| {
        // SAFETY: documented properties of `UNMutableNotificationContent`.
        unsafe {
            let () = msg_send![content, setCategoryIdentifier: &*text(ANSWERED_HERE)];
            let () = msg_send![content, setThreadIdentifier: &*text(&answers.session.0)];
            let () = msg_send![content, setUserInfo: &*info];
        }
    })
}

/// Shows a notice of the app's own, not through NSH, with what `dress` adds to its content.
fn post(id: &str, title: &str, body: &str, dress: impl FnOnce(&AnyObject)) -> bool {
    let classes = (
        center(),
        AnyClass::get(c"UNMutableNotificationContent"),
        AnyClass::get(c"UNNotificationRequest"),
        AnyClass::get(c"UNNotificationSound"),
    );
    let (Some(center), Some(content), Some(request), Some(sound)) = classes else {
        return false;
    };
    // SAFETY: documented classes, factory methods and properties of the
    // UserNotifications framework, which the center being there has loaded.
    unsafe {
        let content: Retained<AnyObject> = msg_send![content, new];
        let () = msg_send![&*content, setTitle: &*text(title)];
        let () = msg_send![&*content, setBody: &*text(body)];
        let sound: Retained<AnyObject> = msg_send![sound, defaultSound];
        let () = msg_send![&*content, setSound: &*sound];
        dress(&content);
        let trigger: Option<&AnyObject> = None;
        let request: Retained<AnyObject> =
            msg_send![request, requestWithIdentifier: &*text(id), content: &*content, trigger: trigger];
        let done = RcBlock::new(|error: *mut NSError| {
            if let Some(error) = error.as_ref() {
                log::warn!("notices: a request was not shown: {}", error.localizedDescription());
            }
        });
        let () = msg_send![&*center, addNotificationRequest: &*request, withCompletionHandler: &*done];
    }
    true
}

#[cfg(test)]
mod tests {
    use icebow_proto::HostId;
    use serde_json::json;

    use super::*;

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
    }
}
