//! What Icebow says of its own updates: a line at the foot of the sidebar while there is
//! something to know, and the parts of Settings → About that act on it.

use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{Tr, tr, tr_args},
    ui::{
        Icon, NavFocusable, Size, Variant, button, group_of, news_strip, reading_document, row_button, rule, setting,
        spaced, toggle,
    },
    updates::{Release, Stage, Updates, updates, version, whats_new},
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

/// Icebow's updates in Settings → About: where they stand and what to do, whether they install by
/// themselves, and what is new in the version that runs.
pub(super) fn about_updates() -> Option<impl IntoElement> {
    let updates = updates()?;
    let stage = computed(move || updates.stage());
    let actions = dynamic(move || {
        let stage = stage.get();
        untracked(|| stage_actions(updates, &stage))
    });
    let offered = when(
        move || offered_notes(&stage.get()).is_some(),
        move || {
            view()
                .child(rule())
                .child(spaced(notes(move || offered_notes(&stage.get()).map(SharedString::from).unwrap_or_default())))
        },
    );
    let automatic = when(
        move || is_desktop() && stage.get() != Stage::NotHere,
        move || {
            view().child(rule()).child(setting(
                Tr("updates.automatic"),
                Tr("updates.automatic_about"),
                toggle(Tr("updates.automatic"), move || updates.automatic(), move |on| updates.set_automatic(on)),
                false,
            ))
        },
    );
    if untracked(|| updates.has_news()) {
        updates.news_read();
    }
    Some(
        view()
            .child(group_of(
                Tr("updates.title"),
                view()
                    .child(setting(
                        Tr("updates.icebow"),
                        move || stage_says(&stage.get()),
                        actions,
                        crate::ui::compact(),
                    ))
                    .child(offered)
                    .child(automatic),
            ))
            .child(group_of(
                move || tr_args("updates.whats_new", &[("version", &version())]),
                spaced(notes(|| SharedString::from(whats_new()))),
            )),
    )
}

/// The way to finish an update whose old host still runs, while it does.
pub(super) fn host_left_behind(desk: Desk) -> impl IntoElement {
    let version = computed(move || desk.host_behind());
    when(
        move || version.with(Option::is_some),
        move || {
            let restart = row_button(Tr("updates.host.restart"), true)
                .on_press(move || desk.replace_host())
                .nav_focus_in_trap(2, 21, false, move || {
                    desk.replace_host();
                    true
                });
            view().child(rule()).child(setting(
                Tr("updates.host.title"),
                move || tr_args("updates.host.about", &[("version", &version.get().unwrap_or_default())]),
                restart,
                crate::ui::compact(),
            ))
        },
    )
}

fn notes(words: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    scroll().w_full().min_w(px(0.0)).max_h(px(280.0)).child(reading_document(words, |_| {}, |_| {}, |_, _| {}))
}

fn offered_notes(stage: &Stage) -> Option<String> {
    match stage {
        Stage::Offered(release) | Stage::Coming { release, .. } | Stage::Ready(release) => release.notes.clone(),
        _ => None,
    }
}

fn stage_says(stage: &Stage) -> SharedString {
    let of = |key: &str, release: &Release| tr_args(key, &[("version", &release.version), ("current", &version())]);
    match stage {
        Stage::Unheard => tr("updates.unheard"),
        Stage::NotHere => tr("updates.not_here"),
        Stage::Looking => tr("updates.looking"),
        Stage::Newest => tr("updates.newest"),
        Stage::Offered(release) => of("updates.offered", release),
        Stage::Coming { release, got, of: Some(of) } if *of > 0 => tr_args(
            "updates.coming_of",
            &[("version", &release.version), ("got", &megabytes(*got)), ("of", &megabytes(*of))],
        ),
        Stage::Coming { release, .. } => of("updates.coming", release),
        Stage::Ready(release) => of("updates.ready", release),
        Stage::Installing(release) => of("updates.installing", release),
        Stage::Failed(why) => tr_args("updates.failed", &[("reason", why)]),
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

fn stage_actions(updates: Updates, stage: &Stage) -> AnyElement {
    let quiet = |says: &'static str, at: u16, act: fn(Updates)| {
        row_button(Tr(says), false).on_press(move || act(updates)).nav_focus_in_trap(2, at, false, move || {
            act(updates);
            true
        })
    };
    let first =
        |says: &'static str, act: fn(Updates)| {
            button(Variant::Primary, Size::Sm, Tr(says).into_reactive())
                .on_press(move || act(updates))
                .nav_focus_in_trap(2, 5, false, move || {
                    act(updates);
                    true
                })
        };
    let row = || view().flex_row().flex_wrap().items_center().gap_1p5();
    match stage {
        Stage::Unheard | Stage::Newest => quiet("updates.look", 5, |updates| updates.look(true)).into_element(),
        Stage::Failed(_) => quiet("common.try_again", 5, |updates| updates.look(true)).into_element(),
        Stage::Offered(release) => row()
            .child(quiet("updates.skip", 4, Updates::skip))
            .child(first(if release.installs { "common.update" } else { "updates.open_page" }, Updates::bring))
            .into_element(),
        Stage::Ready(_) => first("updates.restart", Updates::restart).into_element(),
        Stage::NotHere | Stage::Looking | Stage::Coming { .. } | Stage::Installing(_) => view().into_element(),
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

    #[test]
    fn how_far_a_download_has_come_reads_in_megabytes() {
        let coming = |of| Stage::Coming { release: release(), got: 3_200_000, of };
        assert_eq!(stage_says(&coming(Some(18_400_000))), "Downloading 0.2.0: 3.2 MB of 18.4 MB.");
        assert_eq!(stage_says(&coming(None)), "Downloading 0.2.0…");
    }
}
