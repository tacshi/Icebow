use block2::RcBlock;
use dispatch2::DispatchQueue;
use gannet_proto::SessionId;
use nsh_core::notifications::Notification;
use nsh_platform_apple::notifications::{ForeignNotification, ForeignNotificationHandler, set_foreign_handler};
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSSet, NSString};
use tokio::sync::mpsc::UnboundedSender;

use super::{ALLOW, Answers, DENY, Heard};

const ASKS: &str = "app.capyvibe.gannet.asks";
const ALLOWS: &str = "app.capyvibe.gannet.allow";
const DENIES: &str = "app.capyvibe.gannet.deny";
const UNLOCKED: usize = 1;
const DESTRUCTIVE: usize = 2;
const KEYS: [&str; 5] = ["home", "session", "request", "allow", "deny"];

struct Hears(UnboundedSender<Heard>);

fn answers_of(notification: &ForeignNotification) -> Option<Answers> {
    let field = |key: &str| notification.user_info[key].as_str().map(str::to_owned);
    Some(Answers {
        home: field("home")?.into(),
        session: SessionId(field("session")?),
        request: field("request")?,
        allow: field("allow")?,
        deny: field("deny")?,
    })
}

impl ForeignNotificationHandler for Hears {
    fn pressed(&self, notification: &ForeignNotification) {
        if let Some(answers) = answers_of(notification) {
            drop(self.0.send(Heard::Open { home: answers.home, session: answers.session }));
        }
    }

    fn answered(&self, notification: &ForeignNotification, action: &str) {
        let Some(answers) = answers_of(notification) else { return };
        let choice = match action {
            ALLOWS => answers.allow.clone(),
            DENIES => answers.deny.clone(),
            _ => return,
        };
        drop(self.0.send(answers.chosen(&choice)));
    }
}

pub(super) fn listen(heard: UnboundedSender<Heard>) {
    DispatchQueue::main().exec_async(move || {
        set_foreign_handler(Hears(heard));
        register_categories();
    });
}

fn register_categories() {
    let (Some(center), Some(action), Some(category)) =
        (center(), AnyClass::get(c"UNNotificationAction"), AnyClass::get(c"UNNotificationCategory"))
    else {
        return;
    };
    unsafe {
        let allow: Retained<AnyObject> =
            msg_send![action, actionWithIdentifier: &*text(ALLOWS), title: &*text(ALLOW), options: UNLOCKED];
        let deny: Retained<AnyObject> = msg_send![
            action,
            actionWithIdentifier: &*text(DENIES),
            title: &*text(DENY),
            options: UNLOCKED | DESTRUCTIVE
        ];
        let actions = NSArray::<AnyObject>::from_retained_slice(&[allow, deny]);
        let intents = NSArray::<NSString>::new();
        let asks: Retained<AnyObject> = msg_send![
            category,
            categoryWithIdentifier: &*text(ASKS),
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
    let classes = (
        center(),
        AnyClass::get(c"UNMutableNotificationContent"),
        AnyClass::get(c"UNNotificationRequest"),
        AnyClass::get(c"UNNotificationSound"),
    );
    let (Some(center), Some(content), Some(request), Some(sound)) = classes else {
        return false;
    };
    let home = answers.home.to_string_lossy();
    let values = [home.as_ref(), &answers.session.0, &answers.request, &answers.allow, &answers.deny];
    let (keys, values): (Vec<Retained<NSString>>, Vec<Retained<NSString>>) =
        KEYS.iter().zip(values).map(|(key, value)| (text(key), text(value))).unzip();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let values: Vec<&AnyObject> = values.iter().map(|value| value.as_ref()).collect();
    let info = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
    // SAFETY: documented classes, factory methods and properties of the
    // UserNotifications framework, which the center being there has loaded.
    unsafe {
        let content: Retained<AnyObject> = msg_send![content, new];
        let () = msg_send![&*content, setTitle: &*text(&notice.title)];
        let () = msg_send![&*content, setBody: &*text(&notice.body)];
        let () = msg_send![&*content, setCategoryIdentifier: &*text(ASKS)];
        let () = msg_send![&*content, setThreadIdentifier: &*text(&answers.session.0)];
        let () = msg_send![&*content, setUserInfo: &*info];
        let sound: Retained<AnyObject> = msg_send![sound, defaultSound];
        let () = msg_send![&*content, setSound: &*sound];
        let trigger: Option<&AnyObject> = None;
        let request: Retained<AnyObject> =
            msg_send![request, requestWithIdentifier: &*text(&notice.id), content: &*content, trigger: trigger];
        let done = RcBlock::new(|error: *mut NSError| {
            if let Some(error) = error.as_ref() {
                log::warn!("notices: a request was not shown: {}", error.localizedDescription());
            }
        });
        let () = msg_send![&*center, addNotificationRequest: &*request, withCompletionHandler: &*done];
    }
    true
}
