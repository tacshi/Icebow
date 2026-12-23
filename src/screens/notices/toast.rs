use crate::i18n::tr_string;
use nsh_core::notifications::Notification;
use windows::{
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager},
    Win32::{System::Com::CoTaskMemFree, UI::Shell::GetCurrentProcessExplicitAppUserModelID},
    core::{HSTRING, Result},
};

use super::{ALLOW, Answers, DENY};

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn escape(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    for letter in text.chars().filter(|letter| !letter.is_control() || *letter == '\n') {
        match letter {
            '&' => kept.push_str("&amp;"),
            '<' => kept.push_str("&lt;"),
            '>' => kept.push_str("&gt;"),
            '"' => kept.push_str("&quot;"),
            '\'' => kept.push_str("&apos;"),
            other => kept.push(other),
        }
    }
    kept
}

fn xml(notice: &Notification, answers: &Answers) -> String {
    let button = |content: &str, choice: &str| {
        let arguments = hex(&answers.named(choice));
        format!("<action content=\"{}\" arguments=\"{arguments}\" activationType=\"foreground\"/>", escape(content))
    };
    let (title, body) = (escape(&notice.title), escape(&notice.body));
    let actions = format!("{}{}", button(&tr_string(ALLOW), &answers.allow), button(&tr_string(DENY), &answers.deny));
    format!(
        "<toast launch=\"{}\"><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>{body}</text>\
         </binding></visual><actions>{actions}</actions></toast>",
        hex(&notice.id)
    )
}

fn app() -> Result<String> {
    // SAFETY: the process's id, which the call allocates and the caller frees.
    unsafe {
        let id = GetCurrentProcessExplicitAppUserModelID()?;
        let app = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as *const _));
        Ok(app)
    }
}

fn show(notice: &Notification, answers: &Answers) -> Result<bool> {
    let app = app()?;
    if app.is_empty() {
        return Ok(false);
    }
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app))?;
    if notifier.Setting()? != NotificationSetting::Enabled {
        return Ok(false);
    }
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(xml(notice, answers)))?;
    notifier.Show(&ToastNotification::CreateToastNotification(&document)?)?;
    Ok(true)
}

pub(super) fn ask(notice: &Notification, answers: &Answers) -> bool {
    show(notice, answers).unwrap_or_else(|why| {
        log::warn!("notices: a request was not shown: {why}");
        false
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use icebow_proto::SessionId;

    use super::*;

    #[test]
    fn a_toast_of_a_request_answers_it_with_its_buttons_and_opens_its_session_when_pressed() {
        let answers = Answers {
            home: PathBuf::from(r"C:\Users\Ada\.icebow"),
            session: SessionId("w12".into()),
            request: "r1".into(),
            allow: "allow_once".into(),
            deny: "reject".into(),
        };
        let notice = Notification::new("session:w12:C:\\Users\\Ada\\.icebow", "Tides & <moon>", "Needs you");
        let toast = xml(&notice, &answers);
        assert!(toast.contains("<text>Tides &amp; &lt;moon&gt;</text>"), "{toast}");
        assert!(toast.contains(&format!("launch=\"{}\"", hex(&notice.id))), "{toast}");
        let allow_named = answers.named("allow_once");
        let deny_named = answers.named("reject");
        assert!(allow_named.contains(super::super::local_notice_token()));
        assert!(super::super::answer_naming(&allow_named).is_some());
        assert!(toast.contains(&format!("content=\"Allow once\" arguments=\"{}\"", hex(&allow_named))));
        assert!(toast.contains(&format!("content=\"Deny\" arguments=\"{}\"", hex(&deny_named))));
    }
}
