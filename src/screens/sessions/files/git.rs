//! What a person does to a session's repositories themselves, above its changes: committing, pushing,
//! opening a pull request, putting changes aside and discarding them, without asking the agent.

use std::rc::Rc;

use icebow_proto::{Checkout, GitAct, SessionId, SessionState, SessionSummary};
use nsh_base::{ButtonElement, input, theme};
use nsh_core::prelude::*;

use crate::{
    host::Host,
    i18n::{Tr, tr, tr_args, tr_string},
    keybindings::NavZone,
    screens::github,
    ui::{
        Icon, NavFocusable, Size, Type, Variant, button, confirm_destructive, fingers, label, mono, small_icon_button,
    },
};

/// Does something, and says whether it began.
type Run = Rc<dyn Fn() -> bool>;

/// What a person can do to a repository as it stands now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Can {
    commit: bool,
    push: bool,
    /// Commits wait to be pushed, and nothing to be committed first.
    unpushed: bool,
    open_pull: bool,
    put_aside: bool,
    bring_back: bool,
}

impl Can {
    fn with(checkout: &Checkout, has_open_pull: bool) -> Self {
        let (work, branch) = (checkout.work, checkout.branch.is_some());
        let dirty = !checkout.files.is_empty();
        Self {
            commit: dirty,
            push: branch && work.has_remote,
            unpushed: !dirty && work.unpushed,
            open_pull: !dirty && branch && !work.on_trunk && checkout.opens_pulls && !has_open_pull,
            put_aside: dirty,
            bring_back: !dirty && checkout.stashes > 0,
        }
    }

    fn anything(self) -> bool {
        self.commit || self.unpushed || self.open_pull || self.bring_back
    }
}

/// The repositories of `session` with something to do in them, each with what can be done. `picked`
/// is the changed file looked at, with the folder it is in.
pub(super) fn panel(
    host: Host,
    session: SessionId,
    picked: impl Fn() -> Option<(u32, String)> + Copy + 'static,
) -> View {
    let session = stored(session);
    let known = move || session.with(|id| host.with_sessions(|all| all.iter().find(|known| known.id == *id).cloned()));
    // Looked at again each time the agent rests, or what is told of its work changes.
    let stands = computed(move || known().map(|known| (known.state, known.changes, known.git_work)));
    effect(move || {
        let rests = stands.with(|stands| stands.as_ref().is_some_and(|(state, ..)| rests(*state)));
        if rests && host.connected() && host.can_act_on_git() {
            untracked(|| host.look_at_git(&session.get()));
        }
    });
    let shown = computed(move || {
        let Some(known) = known().filter(|known| host.can_act_on_git() && can_change(known)) else {
            return Vec::new();
        };
        let has_open_pull = github::has_open_pull_request(&known);
        let with_work = |checkout: Checkout| {
            let can = Can::with(&checkout, has_open_pull);
            can.anything().then_some((checkout, can))
        };
        host.checkouts(&known.id).into_iter().filter_map(with_work).collect::<Vec<_>>()
    });
    let title =
        move || known().map(|known| icebow_proto::clean_plugin_title(&known.title).to_owned()).unwrap_or_default();
    let named = move || shown.with(|shown| shown.len() > 1);
    view().child(each(
        move || shown.get(),
        |(checkout, _)| checkout.at,
        move |now, _| repository(host, session, now, named, title, picked),
    ))
}

fn rests(state: SessionState) -> bool {
    !matches!(state, SessionState::Running | SessionState::Waiting)
}

fn can_change(session: &SessionSummary) -> bool {
    rests(session.state)
        && !session.archived
        && session.role.as_ref().is_none_or(|role| role.access != icebow_proto::SidecarAccess::ReadOnly)
}

fn repository(
    host: Host,
    session: Stored<SessionId>,
    now: ReadSignal<(Checkout, Can)>,
    named: impl Fn() -> bool + Copy + 'static,
    title: impl Fn() -> String + Copy + 'static,
    picked: impl Fn() -> Option<(u32, String)> + Copy + 'static,
) -> View {
    let at = untracked(|| now.with(|(checkout, _)| checkout.at));
    let can = move || now.with(|(_, can)| *can);
    let words = signal(String::new());
    let busy = move || host.acting_on_git();
    let act = move |act: GitAct| {
        if untracked(busy) {
            return false;
        }
        host.act_on_git(&session.get(), at, act);
        true
    };
    // Left empty, it is the session's title, as shown in its place.
    let said = move || {
        let typed = words.with_untracked(|words| words.trim().to_owned());
        if typed.is_empty() { untracked(title) } else { typed }
    };
    // What was said was of the changes that are now committed.
    effect(move || {
        if !can().commit {
            words.set(String::new());
        }
    });

    let place = move || {
        now.with(|(checkout, _)| {
            let branch = checkout.branch.clone().unwrap_or_else(|| tr_string("app.git_acts.no_branch"));
            if named() { format!("{} \u{b7} {branch}", checkout.name) } else { branch }
        })
    };
    let stands = move || {
        now.with(|(checkout, _)| match (checkout.files.len(), checkout.work.unpushed) {
            (0, true) => tr("app.git_acts.not_pushed"),
            (0, false) if checkout.stashes > 0 => tr("app.git_acts.put_aside"),
            (0, false) => tr("app.git_acts.all_committed"),
            (n, _) => tr_args("app.git_acts.not_committed", &[("n", &n)]),
        })
    };

    let commit = move |push: bool| act(GitAct::Commit { message: said(), push });
    let message = when(
        move || can().commit,
        move || {
            input()
                .value(move || words.get())
                .on_change(move |text: &str| words.set(text.to_owned()))
                .on_submit(move |_: &str| {
                    commit(false);
                })
                .readonly(busy)
                .placeholder(title)
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(Tr("app.git_acts.commit_message"))
                .w_full()
                .px_2p5()
                .py_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().muted.opacity(0.55))
                .text_size(|| px(if fingers() { 16.0 } else { 13.0 }))
        },
    );
    let pressed = move |shown: fn(Can) -> bool, order: u16, name: &'static str, primary: bool, run: Run| {
        when(
            move || shown(can()),
            move || {
                let run = run.clone();
                let on_remote = run.clone();
                let variant = if primary { Variant::Primary } else { Variant::Soft };
                button(variant, Size::Xs, Tr(name))
                    .disabled(busy)
                    .on_press(move || {
                        run();
                    })
                    .nav_focus_scoped(NavZone::Stage, 0, order, false, move || on_remote())
            },
        )
    };
    let quiet = move |button: ButtonElement, order: u16, run: Run| {
        let on_remote = run.clone();
        button
            .disabled(busy)
            .on_press(move || {
                run();
            })
            .nav_focus_scoped(NavZone::Stage, 0, order, false, move || on_remote())
    };
    let open_pull = move || act(GitAct::OpenPull { title: untracked(title), body: String::new(), draft: false });
    let put_aside = when(
        move || can().put_aside,
        move || {
            let name = || tr("app.git_acts.stash");
            quiet(small_icon_button(Icon::Archive, name), 50, Rc::new(move || act(GitAct::Stash)))
        },
    );
    let bring_back =
        pressed(|can| can.bring_back, 40, "app.git_acts.unstash", false, Rc::new(move || act(GitAct::Unstash)));
    // The file looked at alone, while it is one that is not committed, and all of them otherwise.
    let is_loose = move |path: &str| now.with(|(checkout, _)| checkout.files.iter().any(|file| file.path == path));
    let only = move || picked().filter(|(folder, path)| *folder == at && is_loose(path)).map(|(_, path)| path);
    let discard = when(
        move || can().commit,
        move || {
            let name = move || match only() {
                Some(_) => tr("app.git_acts.discard_file"),
                None => tr("app.git_acts.discard_all"),
            };
            let ask = move || {
                let all = now.with_untracked(|(checkout, _)| {
                    checkout.files.iter().map(|file| file.path.clone()).collect::<Vec<_>>()
                });
                let paths = match untracked(only) {
                    Some(path) => all.into_iter().filter(|loose| *loose == path).collect(),
                    None => all,
                };
                if paths.is_empty() || untracked(busy) {
                    return false;
                }
                let which = match paths.as_slice() {
                    [one] => one.clone().into(),
                    many => tr_args("app.git_acts.n_files", &[("n", &many.len())]),
                };
                confirm_destructive(
                    tr_args("app.git_acts.discard_title", &[("which", &which)]),
                    tr("app.git_acts.discard_about"),
                    tr("app.git_acts.discard"),
                    move || {
                        act(GitAct::Discard { paths });
                    },
                );
                true
            };
            quiet(small_icon_button(Icon::Trash, name), 60, Rc::new(ask))
        },
    );

    let head = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(mono(place, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(label(stands, Type::Meta).text_color(crate::ui::paint::MUTED_FG).flex_shrink_0())
        .child(view().flex_1())
        .child(put_aside)
        .child(discard);
    let buttons = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(pressed(|can| can.commit, 10, "app.git_acts.commit", true, Rc::new(move || commit(false))))
        .child(pressed(
            |can| can.commit && can.push,
            20,
            "app.git_acts.commit_and_push",
            false,
            Rc::new(move || commit(true)),
        ))
        .child(pressed(
            |can| can.push && can.unpushed,
            20,
            "app.git_acts.push",
            false,
            Rc::new(move || act(GitAct::Push)),
        ))
        .child(pressed(|can| can.open_pull, 30, "app.git_acts.open_pull", true, Rc::new(open_pull)))
        .child(bring_back);
    view()
        .w_full()
        .gap_1p5()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(|| theme().border.opacity(0.6))
        .test_id("git-acts")
        .child(head)
        .child(message)
        .child(buttons)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{FileChangeKind, GitWork, LooseFile};

    use super::*;

    fn checkout(files: usize, work: GitWork) -> Checkout {
        let file = |n| LooseFile { path: format!("{n}.txt"), kind: FileChangeKind::Changed };
        Checkout {
            at: 0,
            name: "tides".into(),
            branch: Some("tides".into()),
            work,
            files: (0..files).map(file).collect(),
            stashes: 1,
            opens_pulls: work.has_forge,
        }
    }

    #[test]
    fn only_what_fits_how_the_repository_stands_is_offered() {
        let hosted = GitWork { has_remote: true, has_forge: true, ..GitWork::default() };
        let dirty = Can::with(&checkout(2, GitWork { dirty: true, ..hosted }), false);
        assert!(dirty.commit && dirty.push && dirty.put_aside && !dirty.open_pull && !dirty.bring_back);
        let clean = Can::with(&checkout(0, hosted), false);
        assert!(clean.open_pull && clean.bring_back && !clean.commit && !clean.put_aside);
        assert!(!Can::with(&checkout(0, hosted), true).open_pull, "one is open already");
        assert!(!Can::with(&checkout(0, GitWork { on_trunk: true, ..hosted }), false).open_pull);
        let detached = Checkout { branch: None, ..checkout(1, hosted) };
        assert!(Can::with(&detached, false).commit && !Can::with(&detached, false).push);
        assert!(!Can::with(&Checkout { stashes: 0, ..checkout(0, GitWork::default()) }, false).anything());
    }
}
