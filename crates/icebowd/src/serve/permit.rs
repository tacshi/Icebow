use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{Choice, ChoiceKind, Permission, Request, SessionId};

use crate::{host::Host, machine::permissions};

const USUAL: u64 = 120;
const LONGEST: u64 = 600;
const LOOK_AGAIN: Duration = Duration::from_secs(2);

const ALLOW: &str = "allow";
const NOT_NOW: &str = "not-now";

static NEXT_PERMIT: AtomicU64 = AtomicU64::new(1);

fn asked(permission: &Permission, why: &str) -> Request {
    let choice = |id: &str, name: &str, kind| Choice { id: id.to_owned(), name: name.to_owned(), kind };
    let why = why.trim();
    let seq = NEXT_PERMIT.fetch_add(1, Ordering::Relaxed);
    Request {
        id: format!("permission-{}-{seq}", permission.id),
        title: match permission.title.split_at_checked(1) {
            Some((first, rest)) => format!("Let this computer\u{2019}s agents {}{rest}?", first.to_lowercase()),
            None => format!("Let this computer\u{2019}s agents use {}?", permission.name),
        },
        what: Some(if why.is_empty() { permission.about.clone() } else { why.to_owned() }),
        choices: vec![
            choice(ALLOW, "Allow\u{2026}", ChoiceKind::AllowOnce),
            choice(NOT_NOW, "Not now", ChoiceKind::RejectOnce),
        ],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

async fn allowed(host: &Host, permission: &str) -> Option<Permission> {
    let stand = permissions::stand(host.program()).await;
    stand.needed.into_iter().find(|known| known.id == permission)
}

pub(crate) async fn need(
    host: &Arc<Host>,
    session: &SessionId,
    permission: &str,
    why: &str,
    wait: u64,
) -> Result<String> {
    let stand = permissions::stand(host.program()).await;
    let Some(needed) = stand.needed.iter().find(|known| known.id == permission).cloned() else {
        let known: Vec<String> = stand.needed.iter().map(|known| format!("{} ({})", known.id, known.name)).collect();
        if known.is_empty() {
            bail!("This computer's system asks for nothing Icebow can allow for its agents.")
        }
        bail!("Icebow knows no permission called {permission} here. It knows: {}.", known.join(", "))
    };
    if needed.allowed == Some(true) {
        return Ok(format!(
            "{} is allowed already. If what was refused still fails, the program that was refused may need to be \
             started again.",
            needed.name
        ));
    }
    let request = asked(&needed, why);
    let request_id = request.id.clone();
    struct PendingPermit<'a>(&'a Host, &'a SessionId, String, bool);
    impl<'a> PendingPermit<'a> {
        fn new(host: &'a Host, session: &'a SessionId, request_id: String) -> Self {
            Self(host, session, request_id, true)
        }

        fn disarm(&mut self) {
            self.3 = false;
        }
    }
    impl Drop for PendingPermit<'_> {
        fn drop(&mut self) {
            if self.3 {
                let _ = self.0.expire_approval(self.1, &self.2);
            }
        }
    }
    let mut pending = PendingPermit::new(host, session, request_id);
    let answered = host.raise(session, request)?;
    let answer = answered.await;
    pending.disarm();
    match answer.as_deref() {
        Ok(ALLOW) => {}
        Ok(_) => {
            return Ok(format!(
                "The person chose not to allow {} now. Go on without it, or say in your answer what it is needed for.",
                needed.name
            ));
        }
        Err(_) => bail!("The session ended before the person answered."),
    }
    permissions::ask(permission.to_owned()).await?;
    let until = tokio::time::Instant::now() + Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
    loop {
        if allowed(host, permission).await.is_some_and(|now| now.allowed == Some(true)) {
            return Ok(format!("{} is allowed now. Try again.", needed.name));
        }
        if tokio::time::Instant::now() >= until {
            return Ok(format!(
                "System Settings is open on this computer at {}, and it is not allowed yet. {} Call this again to \
                 go on waiting.",
                needed.name, needed.how
            ));
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_person_is_asked_in_the_agents_words_or_else_in_what_the_permission_is_for() {
        let screen = Permission {
            id: "screen".into(),
            name: "Screen Recording".into(),
            about: "See the screen.".into(),
            allowed: Some(false),
            how: String::new(),
            askable: true,
            ..Permission::default()
        };
        let request = asked(&screen, "  To take a screenshot of the simulator  ");
        assert_eq!(request.title, "Let this computer\u{2019}s agents use Screen Recording?");
        assert_eq!(request.what.as_deref(), Some("To take a screenshot of the simulator"));
        assert!(request.id.starts_with("permission-screen-"), "unexpected id: {}", request.id);
        let second = asked(&screen, "");
        assert_ne!(request.id, second.id, "consecutive permission requests must carry distinct ids");
        assert_eq!(second.what.as_deref(), Some("See the screen."));
        let kinds: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
        assert_eq!(kinds, [("Allow\u{2026}", ChoiceKind::AllowOnce), ("Not now", ChoiceKind::RejectOnce)]);
    }
}
