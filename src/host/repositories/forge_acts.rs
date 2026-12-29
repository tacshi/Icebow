//! What a person has done to a pull request or an issue on its code host. Several may be asked for
//! at once, and each is answered for the one it was asked of, whichever is shown by then.

use icebow_client::ForgeItem;
use icebow_proto::{Call, GitHubDetail};

use crate::{
    host::{AfterAct, ForgeAct, GitHubCache, Host},
    i18n::{tr, tr_args},
};

impl Host {
    /// Asks the code host to do `act` to `on` through `call`. Returns at once: whatever shows `on`
    /// says it is under way until it is done, and then `after` is, or refused.
    pub(crate) fn act_on_forge(&self, on: ForgeItem, act: ForgeAct, call: Call, after: Option<AfterAct>) -> bool {
        self.github.update(|g| g.acting(on.clone(), act));
        let asked = self.client.with(|client| client.act_on(on.clone(), call));
        if !asked {
            self.github.update(|g| {
                g.acted(&on, None);
            });
            self.say(tr("common.host_did_not_hear"));
        } else if let Some(after) = after {
            self.after_acts.with(|all| all.insert(on, after));
        }
        asked
    }

    /// What is under way on `item`, if anything.
    pub(crate) fn forge_act(&self, item: &ForgeItem) -> Option<ForgeAct> {
        self.github.with(|g| g.act_on(item))
    }

    /// The pull request that reverts `item`, just opened while `item` was shown. Told once.
    pub(crate) fn take_reverting(&self, item: &ForgeItem) -> Option<u64> {
        let number = self.github.with(|g| g.reverted_by(item))?;
        self.github.update(GitHubCache::went_on);
        Some(number)
    }

    pub(in crate::host) fn hear_forge_acted(&self, on: ForgeItem, done: Result<Option<Box<GitHubDetail>>, String>) {
        let shown = self.github.with_untracked(|g| g.shows(&on));
        let after = self.after_acts.with(|all| all.remove(&on)).filter(|_| done.is_ok());
        let (told, refused) = match done {
            Ok(now) => (now, None),
            Err(why) => (None, Some(why)),
        };
        let unknown = told.is_none();
        let mut act = None;
        self.github.update(|g| act = g.acted(&on, told.map(|now| *now)));
        // Refused, it may have been done all the same, as a merge after which GitHub went silent; and
        // an older host does not say how a pull request it reviewed stands.
        if unknown && (refused.is_some() || act != Some(ForgeAct::AutoMerge)) {
            let ForgeItem { project, kind, number } = on.clone();
            self.ask(Call::GitHubDetail { project, kind, number });
        }
        match refused {
            Some(why) if shown => self.say(why),
            Some(why) => self.say(tr_args("app.forge_acts.refused", &[("number", &on.number), ("why", &why)])),
            None => {
                if !shown && let Some(says) = act.and_then(|act| act.done(on.number)) {
                    self.say(says);
                }
            }
        }
        if let Some(after) = after {
            after();
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use icebow_proto::{GitHubKind, ProjectId};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::host::{Place, Shared};

    #[test]
    fn what_an_act_leads_to_waits_until_the_code_host_has_done_it() -> Result<(), String> {
        #[component]
        fn AfterActHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-after-act-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let shared = Shared::new(signal(home.clone()));
            let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);

            let project = ProjectId("p1".into());
            let on = ForgeItem { project: project.clone(), kind: GitHubKind::PullRequest, number: 7 };
            let led_to = signal(0);
            let after = move || -> Option<AfterAct> { Some(Box::new(move || led_to.update(|n| *n += 1))) };
            // As once the host heard of it, which this one does not.
            let ask = || {
                host.github.update(|g| g.acting(on.clone(), ForgeAct::RequestChanges));
                host.after_acts.with(|all| all.insert(on.clone(), after().unwrap()));
            };
            let hear = |done| host.hear_for_test(Update::GitHubActed { on: on.clone(), done });

            let call = Call::GitHubDeleteBranch { project, number: 7 };
            assert!(!host.act_on_forge(on.clone(), ForgeAct::DeleteBranch, call, after()));
            hear(Ok(None));
            assert_eq!(led_to.get_untracked(), 0, "never asked");

            ask();
            hear(Err("The head moved".into()));
            assert_eq!(led_to.get_untracked(), 0, "refused");
            ask();
            assert_eq!(led_to.get_untracked(), 0, "under way");
            hear(Ok(None));
            assert_eq!(led_to.get_untracked(), 1);
            hear(Ok(None));
            assert_eq!(led_to.get_untracked(), 1, "once");

            host.hear_for_test(Update::Link(Link::Connected));
            ask();
            host.hear_for_test(Update::Link(Link::Lost("sleep".into())));
            hear(Ok(None));
            assert_eq!(led_to.get_untracked(), 1, "nobody can tell any more whether it was done");

            host.end();
            let _ = std::fs::remove_dir_all(&home);
            view().child(text("after-ok"))
        }

        let mut cfg = EngineConfig::new(Root::of::<AfterActHarness>());
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("text:after-ok")
    }
}
