//! What the foot of the sidebar says of Icebow's own updates, while there is something to know.

use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{tr, tr_args},
    ui::{Icon, news_strip},
    updates::{Release, Stage, updates, version},
};

/// The line at the foot of the sidebar: a release to bring, one coming or ready, or what an update
/// changed. Pressing it opens Settings → About, where each is acted on.
pub(super) fn update_strip(desk: Desk, open_about: impl Fn() + Copy + 'static) -> Option<impl IntoElement> {
    let updates = updates()?;
    let says =
        computed(move || strip_says(&updates.stage(), desk.host_behind().is_some(), updates.has_news(), &version()));
    Some(when(
        move || says.with(Option::is_some),
        move || {
            news_strip(
                move || {
                    if matches!(updates.stage(), Stage::Offered(_) | Stage::Coming { .. } | Stage::Ready(_)) {
                        Icon::Update
                    } else {
                        Icon::Sparkles
                    }
                },
                move || says.get().unwrap_or_default(),
                open_about,
            )
        },
    ))
}

fn strip_says(stage: &Stage, host_behind: bool, news: bool, runs: &str) -> Option<SharedString> {
    let of = |key: &str, release: &Release| Some(tr_args(key, &[("version", &release.version)]));
    match stage {
        Stage::Offered(release) => of("updates.strip.offered", release),
        Stage::Coming { release, .. } => of("updates.strip.coming", release),
        Stage::Ready(release) | Stage::Installing(release) => of("updates.strip.ready", release),
        _ if host_behind => Some(tr("updates.strip.host")),
        _ if news => Some(tr_args("updates.strip.updated", &[("version", &runs)])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        Release { version: "0.2.0".to_owned(), notes: Some("- Faster".to_owned()), installs: true }
    }

    #[test]
    fn the_strip_speaks_only_when_there_is_something_to_know() {
        assert_eq!(strip_says(&Stage::Newest, false, false, "0.1.0"), None);
        assert_eq!(strip_says(&Stage::Failed("no network".to_owned()), false, false, "0.1.0"), None);
        assert_eq!(strip_says(&Stage::Newest, false, true, "0.1.0").unwrap(), "Icebow was updated to 0.1.0");
        let behind = strip_says(&Stage::Newest, true, true, "0.1.0").unwrap();
        assert_eq!(behind, "Restart Icebow’s host to finish updating");
        assert_eq!(strip_says(&Stage::Ready(release()), true, true, "0.1.0").unwrap(), "Icebow 0.2.0 is ready");
    }
}
