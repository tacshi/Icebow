//! Connected code-host repositories shown in the command palette's Repos and All modes.

use icebow_proto::ForgeRemote;
use nsh_core::prelude::*;

use super::{Entry, EntryKind, Mode, Open, PaletteView, matches_query};
use crate::{
    desk::{CloudRepo, Desk, cloud_repo_subtitle},
    host::{Host, remote_short_name},
    ui::Icon,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CloudRepoPaletteRow {
    pub host_idx: usize,
    pub remote: ForgeRemote,
    pub name: String,
    pub subtitle: String,
    pub description: String,
}

pub(super) fn cloud_repo_entry(row: &CloudRepoPaletteRow) -> Entry {
    Entry {
        key: format!("cloud:{}:{}/{}", row.host_idx, row.remote.host, row.remote.repo),
        title: row.name.clone(),
        subtitle: row.subtitle.clone(),
        shortcut: "",
        emblem: Icon::Code.into(),
        kind: EntryKind::CloudRepo { host_idx: row.host_idx, remote: row.remote.clone() },
    }
}

pub(super) fn cloud_repo_matches(query: &str, row: &CloudRepoPaletteRow) -> bool {
    matches_query(query, &[&row.name, &row.remote.repo, &row.remote.host, &row.description])
}

pub(super) fn should_schedule_palette_remote_search(
    mode: Mode,
    trimmed: &str,
    supported: bool,
    has_cloud: bool,
    last_searched: &str,
) -> bool {
    if mode == Mode::Commands || trimmed.is_empty() || !supported || last_searched == trimmed {
        return false;
    }
    match mode {
        Mode::Repos => trimmed.chars().count() >= 2 || !has_cloud,
        Mode::All => !has_cloud,
        Mode::Commands => false,
    }
}

pub(super) fn install_remote_search_effect(
    open: Open,
    query: Signal<String>,
    snapshot: Memo<(PaletteView, Vec<Host>)>,
    desk: Desk,
) {
    install_remote_search_effect_with(
        open,
        query,
        computed(move || {
            snapshot.with(|(v, _)| v.entries.iter().any(|e| matches!(e.kind, EntryKind::CloudRepo { .. })))
        }),
        move || !desk.cloud_hosts().is_empty(),
        move |trimmed| desk.search_cloud_repos(trimmed),
    );
}

fn install_remote_search_effect_with(
    open: Open,
    query: Signal<String>,
    has_cloud: Memo<bool>,
    supported: impl Fn() -> bool + Copy + 'static,
    dispatch: impl Fn(&str) + Copy + 'static,
) {
    let timer_owner = Owner::current();
    let remote_search_seq = stored(0_u64);
    let last_dispatched_query = stored(String::new());
    let pending_target = stored(None::<(Mode, String)>);
    let invalidate_pending = move || {
        remote_search_seq.with(|s| {
            *s = s.wrapping_add(1);
        });
        pending_target.replace(None);
    };
    effect(move || {
        let Some(current_mode) = open.get() else {
            invalidate_pending();
            last_dispatched_query.with(String::clear);
            return;
        };
        if current_mode == Mode::Commands {
            invalidate_pending();
            last_dispatched_query.with(String::clear);
            return;
        }
        let q = query.get();
        let trimmed = q.trim().to_owned();
        if trimmed.is_empty() {
            invalidate_pending();
            last_dispatched_query.with(String::clear);
            return;
        }
        let has_cloud = has_cloud.get();
        let supported = untracked(supported);
        let should_search = last_dispatched_query
            .with(|last| should_schedule_palette_remote_search(current_mode, &trimmed, supported, has_cloud, last));
        if !should_search {
            // If a previously armed search was for a different mode or query, invalidate it so it
            // cannot fire after `has_cloud` or mode changed.
            if pending_target.with(|p| p.as_ref().is_some_and(|(m, q)| *m != current_mode || q != &trimmed)) {
                invalidate_pending();
            }
            return;
        }
        // Keep the existing debounce timer alive when the exact same `(mode, query)` is already pending.
        if pending_target.with(|p| p.as_ref().is_some_and(|(m, q)| *m == current_mode && q == &trimmed)) {
            return;
        }
        pending_target.replace(Some((current_mode, trimmed.clone())));
        let next_seq = remote_search_seq.with(|s| {
            *s = s.wrapping_add(1);
            *s
        });
        timer_owner.run(|| {
            drop(set_timeout(std::time::Duration::from_millis(300), move || {
                let mode_now = untracked(|| open.try_get()).flatten();
                let query_matches = untracked(|| query.try_get()).is_some_and(|cur| cur.trim() == trimmed);
                if remote_search_seq.try_with(|s| *s) == Some(next_seq)
                    && mode_now == Some(current_mode)
                    && mode_now != Some(Mode::Commands)
                    && query_matches
                {
                    let _ = pending_target.try_with(|p| *p = None);
                    let _ = last_dispatched_query.try_with(|last| last.clone_from(&trimmed));
                    dispatch(&trimmed);
                }
            }));
        });
    });
}

/// The repositories no computer has checked out: one that a computer has is among the projects.
pub(super) fn collect_cloud_repos(desk: Desk, host_index: &mut impl FnMut(Host) -> usize) -> Vec<CloudRepoPaletteRow> {
    let current = desk.current();
    let uncloned = desk.cloud_repos().repos.into_iter().filter(|row| !row.checked_out);
    uncloned
        .map(|CloudRepo { host, repo, .. }| {
            let elsewhere = (host != current).then(|| host.computer_name());
            CloudRepoPaletteRow {
                host_idx: host_index(host),
                name: remote_short_name(&repo.full_name),
                subtitle: cloud_repo_subtitle(&repo, elsewhere.as_deref()),
                remote: ForgeRemote { kind: repo.kind, host: repo.host, repo: repo.full_name },
                description: repo.description,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;

    #[test]
    fn clearing_query_or_switching_to_commands_cancels_pending_remote_search() {
        #[component]
        fn CloudDebounceHarness() -> impl IntoElement {
            let open: Open = signal(Some(Mode::Repos));
            let query = signal(String::new());
            let has_cloud = computed(|| false);
            let dispatched = signal(Vec::<String>::new());
            install_remote_search_effect_with(
                open,
                query,
                has_cloud,
                || true,
                move |q| {
                    dispatched.update(|list| list.push(q.to_owned()));
                },
            );
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(
                        nsh_base::button()
                            .test_id("type-foo")
                            .on_press(move || query.set("foo".into()))
                            .child(text("type-foo")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("clear-query")
                            .on_press(move || query.set(String::new()))
                            .child(text("clear-query")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("type-bar")
                            .on_press(move || query.set("bar".into()))
                            .child(text("type-bar")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("mode-commands")
                            .on_press(move || open.set(Some(Mode::Commands)))
                            .child(text("mode-commands")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("mode-repos-baz")
                            .on_press(move || {
                                open.set(Some(Mode::Repos));
                                query.set("baz".into());
                            })
                            .child(text("mode-repos-baz")),
                    )
                    .child(text(move || format!("dispatched:{:?}", dispatched.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<CloudDebounceHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:type-foo").unwrap();

        // Schedule "foo", then clear the query before the 300ms debounce expires.
        app.press("id:type-foo").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        app.press("id:clear-query").unwrap();
        app.wait(Duration::from_millis(360)).unwrap();
        app.wait_for("text:dispatched:[]").unwrap();

        // Schedule "bar", then switch to Commands mode before the 300ms debounce expires.
        app.press("id:type-bar").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        app.press("id:mode-commands").unwrap();
        app.wait(Duration::from_millis(360)).unwrap();
        app.wait_for("text:dispatched:[]").unwrap();

        // A valid query left active in Repos mode still dispatches once after 300ms.
        app.press("id:mode-repos-baz").unwrap();
        app.wait(Duration::from_millis(400)).unwrap();
        app.wait_for("text:dispatched:[\"baz\"]").unwrap();
    }

    #[test]
    fn switching_from_all_to_repos_during_debounce_still_dispatches_search() {
        #[component]
        fn ModeSwitchHarness() -> impl IntoElement {
            let open: Open = signal(Some(Mode::All));
            let query = signal(String::new());
            let has_cloud = computed(|| false);
            let dispatched = signal(Vec::<String>::new());
            install_remote_search_effect_with(
                open,
                query,
                has_cloud,
                || true,
                move |q| {
                    dispatched.update(|list| list.push(q.to_owned()));
                },
            );
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(
                        nsh_base::button()
                            .test_id("type-icebow")
                            .on_press(move || query.set("icebow".into()))
                            .child(text("type-icebow")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("switch-repos")
                            .on_press(move || open.set(Some(Mode::Repos)))
                            .child(text("switch-repos")),
                    )
                    .child(text(move || format!("dispatched:{:?}", dispatched.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ModeSwitchHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:type-icebow").unwrap();

        // Start typing "icebow" in All mode, then switch to Repos mode mid-debounce.
        app.press("id:type-icebow").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        app.press("id:switch-repos").unwrap();

        // The Repos mode replacement timer must fire once after debounce instead of being suppressed!
        app.wait(Duration::from_millis(420)).unwrap();
        app.wait_for("text:dispatched:[\"icebow\"]").unwrap();
    }
}
