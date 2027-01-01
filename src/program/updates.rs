//! Icebow's own updates: looking for a newer release, bringing it, and what changed in the one
//! that runs. NSH's updater downloads, checks and installs; what the person is told and asked is
//! here, so Settings and the sidebar say the same.

use std::time::Duration;

use nsh_core::{
    prelude::*,
    runtime::{UpdatePrompt, UpdatePromptOptions, prompt_for_update, set_update_presenter},
};

use crate::{
    i18n::{active_locale_tag, tr_args_string},
    prefs::Prefs,
};

/// What a packaged Icebow knows of its updates; a development build ships none.
const CONFIG: &str = "asset:/nsh-updater.json";
const FIRST_LOOK: Duration = Duration::from_secs(20);
const LOOKS_AGAIN: Duration = Duration::from_secs(12 * 60 * 60);

/// Where Icebow's own update stands.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum Stage {
    /// Not looked for yet.
    #[default]
    Unheard,
    /// This build takes no updates: a development one, or one a store keeps up to date.
    NotHere,
    Looking,
    /// The newest release is the one that runs.
    Newest,
    /// Asking whether to bring the newer release.
    Offered(Release),
    Coming {
        release: Release,
        got: u64,
        of: Option<u64>,
    },
    /// Downloaded: it installs as Icebow quits, or at once if the person restarts it.
    Ready(Release),
    Installing(Release),
    Failed(String),
}

/// A newer release of Icebow.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Release {
    pub(crate) version: String,
    pub(crate) notes: Option<String>,
    /// Whether Icebow installs it itself; else its page has it.
    pub(crate) installs: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Updates {
    stage: Signal<Stage>,
    news: Signal<bool>,
    offer: Stored<Option<UpdatePrompt>>,
    prefs: Prefs,
    owner: Owner,
}

/// The surface's updates, once [`start`] has made them.
#[derive(Clone, Copy, Default)]
struct Kept(Option<Updates>);

/// Starts looking for newer releases: shortly after Icebow starts, then twice a day.
pub(crate) fn start(prefs: Prefs) -> Updates {
    let updates = Updates {
        stage: signal(Stage::default()),
        news: signal(untracked(|| has_news(&prefs.seen_version(), &version()))),
        offer: stored(None),
        prefs,
        owner: Owner::current(),
    };
    if !untracked(|| updates.news.get()) {
        updates.news_read();
    }
    global::<Kept>().set(Kept(Some(updates)));
    set_update_presenter(move |prompt| {
        updates.offered(prompt.clone());
        true
    });
    set_timeout(FIRST_LOOK, move || updates.look(false));
    set_interval(LOOKS_AGAIN, move || updates.look(false));
    updates
}

pub(crate) fn updates() -> Option<Updates> {
    try_global::<Kept>().and_then(|kept| kept.get_untracked().0)
}

/// The version of Icebow that runs.
pub(crate) fn version() -> String {
    app_info().and_then(|info| info.version).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

/// What changed in the version that runs, in the person's language.
pub(crate) fn whats_new() -> &'static str {
    whats_new_for(&active_locale_tag())
}

fn whats_new_for(tag: &str) -> &'static str {
    let lower = tag.trim().to_ascii_lowercase().replace('_', "-");
    if lower == "zh-hant"
        || lower.starts_with("zh-hant-")
        || lower == "zh-tw"
        || lower.starts_with("zh-tw-")
        || lower == "zh-hk"
        || lower.starts_with("zh-hk-")
        || lower == "zh-mo"
        || lower.starts_with("zh-mo-")
    {
        include_str!("../../release-notes/zh-Hant.md")
    } else if lower == "zh" || lower.starts_with("zh-") {
        include_str!("../../release-notes/zh-Hans.md")
    } else if lower == "ja" || lower.starts_with("ja-") {
        include_str!("../../release-notes/ja.md")
    } else if lower == "ko" || lower.starts_with("ko-") {
        include_str!("../../release-notes/ko.md")
    } else if lower == "fr" || lower.starts_with("fr-") {
        include_str!("../../release-notes/fr.md")
    } else if lower == "es" || lower.starts_with("es-") {
        include_str!("../../release-notes/es.md")
    } else {
        include_str!("../../release-notes/en.md")
    }
}

/// Whether the version that runs is one the person has not been told of: never on a first run,
/// where all of Icebow is new.
fn has_news(seen: &str, runs: &str) -> bool {
    !seen.is_empty() && seen != runs
}

/// Whether a look the person did not ask for says it found `version`.
fn worth_saying(asked: bool, version: &str, skipped: &str) -> bool {
    asked || version != skipped
}

impl Updates {
    pub(crate) fn stage(&self) -> Stage {
        self.stage.get()
    }

    /// Whether Icebow was updated since the person last read what is new.
    pub(crate) fn has_news(&self) -> bool {
        self.news.get()
    }

    pub(crate) fn news_read(&self) {
        self.news.set(false);
        if untracked(|| self.prefs.seen_version()) != version() {
            self.prefs.set_seen_version(&version());
        }
    }

    pub(crate) fn automatic(&self) -> bool {
        self.prefs.updates_auto()
    }

    pub(crate) fn set_automatic(&self, on: bool) {
        self.prefs.set_updates_auto(on);
        if on && matches!(self.stage.get_untracked(), Stage::Offered(ref release) if release.installs) {
            self.bring();
        }
    }

    /// Looks for a newer release. One the person did not ask for (`asked`) stays quiet unless it
    /// finds one, and never interrupts an update under way.
    pub(crate) fn look(self, asked: bool) {
        let before = self.stage.get_untracked();
        let busy = matches!(before, Stage::Looking | Stage::Coming { .. } | Stage::Ready(_) | Stage::Installing(_));
        if busy || before == Stage::NotHere || (!asked && matches!(before, Stage::Offered(_))) {
            return;
        }
        if asked {
            self.stage.set(Stage::Looking);
        }
        let looks = async move {
            match newest().await {
                Ok(None) => self.stage.set(Stage::NotHere),
                Ok(Some(None)) => self.stage.set(Stage::Newest),
                Ok(Some(Some(version))) => {
                    if worth_saying(asked, &version, &untracked(|| self.prefs.updates_skipped())) {
                        let tag = untracked(active_locale_tag);
                        prompt_for_update(UpdatePromptOptions::default().locale(tag).quiet(!asked)).await;
                    }
                    if self.stage.get_untracked() == Stage::Looking {
                        // There is a newer release, though none was offered here: on a phone NSH offers it in
                        // an alert of its own.
                        self.stage.set(Stage::Unheard);
                    }
                }
                Err(why) => {
                    log::warn!("looking for a newer Icebow: {why}");
                    if asked {
                        self.stage.set(Stage::Failed(why));
                    }
                }
            }
        };
        self.owner.run(|| drop(spawn(looks)));
    }

    fn offered(self, prompt: UpdatePrompt) {
        let release = Release {
            version: prompt.version.clone(),
            notes: prompt.notes.clone().filter(|notes| !notes.trim().is_empty()),
            installs: prompt.can_install,
        };
        self.offer.replace(Some(prompt));
        let installs = release.installs;
        self.stage.set(Stage::Offered(release));
        if installs && untracked(|| self.automatic()) {
            self.bring();
        }
    }

    /// Downloads the release offered, so it installs as Icebow quits; where Icebow cannot install
    /// it itself, opens its page.
    pub(crate) fn bring(self) {
        let (Some(prompt), Stage::Offered(release)) = (self.offer.get(), self.stage.get_untracked()) else {
            return self.look(true);
        };
        if !release.installs {
            self.owner.run(|| {
                drop(spawn(async move {
                    let _ = prompt.open_url().await;
                }))
            });
            return;
        }
        self.stage.set(Stage::Coming { release: release.clone(), got: 0, of: None });
        let coming = release.clone();
        let brings = async move {
            let done = prompt
                .download(move |got, of| self.stage.set(Stage::Coming { release: coming.clone(), got, of }))
                .await;
            let done = match done {
                Ok(()) => prompt.install_on_quit().await,
                Err(why) => Err(why),
            };
            self.stage.set(match done {
                Ok(()) => Stage::Ready(release),
                Err(why) => Stage::Failed(why),
            });
        };
        self.owner.run(|| drop(spawn(brings)));
    }

    /// Installs the release downloaded and starts Icebow again in it.
    pub(crate) fn restart(self) {
        let (Some(prompt), Stage::Ready(release)) = (self.offer.get(), self.stage.get_untracked()) else { return };
        self.stage.set(Stage::Installing(release));
        let installs = async move {
            if let Err(why) = prompt.install_and_restart().await {
                self.stage.set(Stage::Failed(why));
            }
        };
        self.owner.run(|| drop(spawn(installs)));
    }

    /// Offers this release no more; a later one is offered again.
    pub(crate) fn skip(self) {
        if let Stage::Offered(release) = self.stage.get_untracked() {
            self.prefs.skip_update(&release.version);
            self.stage.set(Stage::Unheard);
        }
    }
}

/// The version of the newest release if it is newer than the one that runs, `Some(None)` if it is
/// not, and `None` where this build takes no updates.
async fn newest() -> Result<Option<Option<String>>, String> {
    let Ok(config) = body(CONFIG.to_owned()).await else { return Ok(None) };
    let config = nsh_updater::Config::parse(&config).map_err(|err| err.to_string())?;
    if !config.has_source() {
        return Ok(None);
    }
    let manifest = body(config.manifest_url()).await?;
    let signature = match config.signature_url() {
        Some(url) => Some(body(url).await?),
        None => None,
    };
    config
        .check(&manifest, signature.as_deref(), &nsh_updater::platform())
        .map(|found| Some(found.map(|found| found.version)))
        .map_err(|err| err.to_string())
}

async fn body(url: String) -> Result<Vec<u8>, String> {
    let response = fetch(url.as_str()).await?;
    if !response.ok() {
        return Err(untracked(|| tr_args_string("updates.answered", &[("status", &response.status())])));
    }
    Ok(response.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_is_of_an_update_and_never_of_a_first_run() {
        assert!(!has_news("", "0.1.0"));
        assert!(!has_news("0.1.0", "0.1.0"));
        assert!(has_news("0.1.0", "0.2.0"));
    }

    #[test]
    fn a_skipped_release_is_offered_only_when_asked_for() {
        assert!(!worth_saying(false, "0.2.0", "0.2.0"));
        assert!(worth_saying(true, "0.2.0", "0.2.0"));
        assert!(worth_saying(false, "0.3.0", "0.2.0"));
    }

    #[test]
    fn whats_new_resolves_all_chinese_locale_tags() {
        let en = include_str!("../../release-notes/en.md");
        let hans = include_str!("../../release-notes/zh-Hans.md");
        let hant = include_str!("../../release-notes/zh-Hant.md");
        for tag in ["zh", "zh-CN", "zh-SG", "zh-Hans", "zh-Hans-CN"] {
            assert_eq!(whats_new_for(tag), hans, "expected zh-Hans release notes for {tag}");
        }
        for tag in ["zh-TW", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-TW"] {
            assert_eq!(whats_new_for(tag), hant, "expected zh-Hant release notes for {tag}");
        }
        assert_eq!(whats_new_for("en-US"), en);
    }
}
