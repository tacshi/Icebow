//! Setting Icebow up, a step at a time, the first time it opens on a computer: where the person's
//! agents work, the agents themselves, the sessions they had in the agents' own apps, the folders
//! they work in, what agents may do on this computer, and a phone. Each step is a part of Settings shown in its turn: any can
//! be passed by, and none is asked twice. A computer that only looks in sets up a new computer it
//! pairs with from here too, but for what only that computer's own screen may allow. Phones and
//! tablets skip this flow and go straight to Sessions (agents and import remain in Settings).

use std::collections::HashSet;

use icebow_proto::{AGENT_CUSTOM, Call, DeviceId, KeptFolder};

use nsh_core::{element::IntoChild, prelude::*};
use web_time::{SystemTime, UNIX_EPOCH};

use super::{
    agents::{agent_rows, guardian_setting, sign_in, signs_in},
    paired::copy_long,
    permissions::permissions,
    workspace::{Open, called, project_folders},
};
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, l, tr, tr_args, tr_count},
    ui::{
        Devices, Icon, NavFocusable, Paired, Pick, PickStyle, Size, Variant, agent_list, button, group_of, note,
        off_card, onboarding, pick, refresh_spin, row_button, rule, setting, small_refresh_button, spaced, toggle,
        words_rise,
    },
};

const ROLE: &str = "role";
const AGENTS: &str = "agents";
const HISTORY: &str = "history";
const PROJECTS: &str = "projects";
const PERMISSIONS: &str = "permissions";
const PHONE: &str = "phone";

/// How wide a step stands.
const MEASURE: f32 = 560.0;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How far back sessions are offered first, in days.
const USUAL_DAYS: &str = "30";

/// The steps that set up the host this device works with, in order: all of them on the computer
/// that runs it, and those another computer may do for a new host it pairs with. None on phones
/// and tablets, or until the host has said what it has.
fn steps(desk: Desk) -> Vec<&'static str> {
    if !is_desktop() {
        return Vec::new();
    }
    if let Some(own) = desk.own() {
        return if own.settings().is_some() { vec![AGENTS, HISTORY, PROJECTS, PERMISSIONS, PHONE] } else { Vec::new() };
    }
    let host = desk.current();
    let new = host.has_host() && host.settings().is_some() && !host.has_sessions();
    if new { vec![AGENTS, HISTORY] } else { Vec::new() }
}

/// The step to show now, if any is left.
pub(crate) fn step(desk: Desk) -> Option<&'static str> {
    let prefs = desk.prefs();
    due(&steps(desk), |step| prefs.welcomed(step))
}

/// The first of `steps` not yet done. One added to the setup later is not asked of a person who has
/// been through what comes after it.
fn due(steps: &[&'static str], done: impl Fn(&str) -> bool) -> Option<&'static str> {
    let last = steps.iter().rposition(|step| done(step));
    steps.iter().enumerate().find(|(at, step)| !done(step) && (**step != PROJECTS || last < Some(*at))).map(|(_, s)| *s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportPhase {
    Idle,
    Requested,
    Bringing,
}

/// Settings → Import: live controls for bringing in sessions from Claude Code and Codex on `host`,
/// both automatically as new ones go quiet and on demand by time range and folder.
pub(crate) fn import_on(host: Host) -> impl IntoElement {
    view()
        .child(when(move || !host.has_host(), || note(Tr("settings.sessions.import_pair_first"))))
        .child(when(move || host.has_host(), move || import_body(host)))
}

fn import_summary(folders: &[KeptFolder]) -> SharedString {
    let total = folders.iter().map(KeptFolder::sessions).sum::<u32>();
    match (total, folders.len()) {
        (1, 1) => tr("settings.sessions.import_found_one"),
        (_, 1) => tr_args("settings.sessions.import_found_one_folder", &[("sessions", &total)]),
        _ => tr_args("settings.sessions.import_found", &[("sessions", &total), ("folders", &folders.len())]),
    }
}

fn import_body(host: Host) -> impl IntoElement {
    host.look_settings();
    let days = signal(SharedString::from(USUAL_DAYS));
    let passed: Signal<HashSet<String>> = signal(HashSet::new());
    let phase = signal(ImportPhase::Idle);
    let imported: Signal<Option<u32>> = signal(None);
    let baseline_sessions = signal(0_usize);
    effect(move || {
        let range = days.get();
        imported.set(None);
        host.look_kept(since(&range));
    });
    effect(move || {
        let bringing = host.settings().and_then(|settings| settings.bringing);
        let sessions_now = host.with_sessions(<[icebow_proto::SessionSummary]>::len);
        match (phase.get_untracked(), bringing.is_some()) {
            (_, true) => phase.set(ImportPhase::Bringing),
            (ImportPhase::Bringing, false) => {
                phase.set(ImportPhase::Idle);
                host.look_kept(since(&days.get_untracked()));
            }
            (ImportPhase::Requested, false) if sessions_now > baseline_sessions.get_untracked() => {
                phase.set(ImportPhase::Idle);
                host.look_kept(since(&days.get_untracked()));
            }
            _ => {}
        }
    });
    let kept = move || host.kept();
    let chosen = move || {
        let passed = passed.get();
        kept().unwrap_or_default().into_iter().filter(|folder| !passed.contains(&folder.folder)).collect::<Vec<_>>()
    };
    let count = move || chosen().iter().map(KeptFolder::sessions).sum::<u32>();
    let bringing = move || host.settings().and_then(|settings| settings.bringing);
    let busy = move || bringing().is_some() || phase.get() != ImportPhase::Idle;
    let about = move || match kept() {
        None => tr("settings.sessions.import_looking"),
        Some(all) if all.is_empty() => match imported.get() {
            Some(1) => tr("settings.sessions.import_done_one"),
            Some(many) => tr_args("settings.sessions.import_done_many", &[("count", &many)]),
            None => tr("settings.sessions.import_none"),
        },
        Some(all) => import_summary(&all),
    };
    let new_ones = move || host.settings().is_some_and(|settings| settings.bring_in_new);
    let keep = setting(
        Tr("settings.sessions.import_keep_title"),
        Tr("settings.sessions.import_keep_about"),
        toggle(Tr("settings.sessions.import_keep_title"), new_ones, move |on| {
            host.set("bring_in_new", if on { "true" } else { "false" })
        }),
        false,
    );
    let when_from = setting(
        Tr("settings.sessions.import_time_range"),
        "",
        pick(
            PickStyle::Standard,
            l("settings.sessions.import_time_range"),
            window_picks,
            move || days.get(),
            || false,
            move |key: &SharedString| days.set(key.clone()),
        ),
        false,
    );
    let status = move || {
        if let Some(now) = bringing() {
            return tr_args("settings.sessions.importing_progress", &[("done", &now.done), ("total", &now.of)]);
        }
        if phase.get() != ImportPhase::Idle {
            return tr("settings.sessions.importing_starting");
        }
        if kept().is_none() {
            return tr("common.checking");
        }
        match count() {
            0 => tr("settings.sessions.import_none_selected"),
            _ => SharedString::default(),
        }
    };
    let import_label = move || {
        if busy() {
            return tr("settings.sessions.importing");
        }
        match count() {
            0 => tr("settings.sessions.import"),
            n => tr_count("settings.sessions.import_one", "settings.sessions.import_many", n as usize),
        }
    };
    let do_import = move || {
        if busy() || count() == 0 {
            return;
        }
        let all = kept().unwrap_or_default();
        let (chosen, skipped): (Vec<KeptFolder>, Vec<KeptFolder>) =
            all.into_iter().partition(|folder| !passed.with_untracked(|passed| passed.contains(&folder.folder)));
        let total = chosen.iter().map(KeptFolder::sessions).sum::<u32>();
        let names = |folders: Vec<KeptFolder>| folders.into_iter().map(|folder| folder.folder).collect();
        baseline_sessions.set(host.with_sessions(<[icebow_proto::SessionSummary]>::len));
        imported.set(Some(total));
        phase.set(ImportPhase::Requested);
        host.command(Call::BringIn {
            since_ms: since(&days.get_untracked()),
            folders: names(chosen),
            passed: names(skipped),
        });
    };
    let spin = refresh_spin(move || kept().is_none());
    let controls = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            small_refresh_button(|| tr("common.refresh"), spin)
                .test_id("settings-import-refresh")
                .disabled(move || kept().is_none() || busy())
                .on_press(move || {
                    spin.trigger();
                    imported.set(None);
                    host.look_kept(since(&days.get_untracked()));
                })
                .nav_focus_in_scope_when(
                    2,
                    20,
                    false,
                    move || kept().is_some() && !busy(),
                    move || {
                        spin.trigger();
                        imported.set(None);
                        host.look_kept(since(&days.get_untracked()));
                        true
                    },
                ),
        )
        .child(
            button(Variant::Primary, Size::Sm, import_label)
                .test_id("settings-import-go")
                .disabled(move || count() == 0 || busy())
                .on_press(do_import)
                .nav_focus_in_scope_when(
                    2,
                    21,
                    false,
                    move || count() > 0 && !busy(),
                    move || {
                        do_import();
                        true
                    },
                ),
        );
    let action_row = setting(Tr("settings.sessions.import"), status, controls, true);
    view()
        .child(view().mb_6().child(off_card(note(about))))
        .child(group_of(Tr("settings.sessions.import_automatic_group"), keep))
        .child(group_of(
            Tr("settings.sessions.import_earlier_group"),
            view().child(when_from).child(rule()).child(action_row),
        ))
        .child(folder_group(host, kept, passed))
}

/// The first question on a computer Icebow has never run on: whether the agents work here or on
/// another computer this one only looks in on.
pub(crate) fn role(desk: Desk) -> impl IntoElement {
    let choose = move |local| {
        desk.prefs().set_welcomed(ROLE, true);
        desk.set_local_host(local);
    };
    role_choices(choose)
}

fn role_choices(choose: impl Fn(bool) + Copy + 'static) -> impl IntoElement {
    let card = move |local, glyph, id: &'static str, name: Tr, about: Tr| {
        onboarding::choice(glyph, name, about)
            .accessibility_label(move || Some(SharedString::from(format!("{}. {}", tr(name.0), tr(about.0)))))
            .test_id(id)
            .on_press(move || choose(local))
            .nav_focus_in_scope(2, if local { 10 } else { 20 }, false, move || {
                choose(local);
                true
            })
    };
    let choices = view()
        .gap_3()
        .child(card(
            true,
            Icon::Laptop,
            "On this computer",
            Tr("settings.welcome.role.here"),
            Tr("settings.welcome.role.here_about"),
        ))
        .child(card(
            false,
            Icon::MoveTo,
            "On another computer",
            Tr("settings.welcome.role.there"),
            Tr("settings.welcome.role.there_about"),
        ));
    let column = view()
        .w_full()
        .max_w(px(480.0))
        .gap_6()
        .child(onboarding::introduction())
        .child(onboarding::heading(Tr("settings.welcome.role.title")).text_center())
        .child(choices)
        .child(note(Tr("settings.welcome.role.about")).text_center());
    scroll()
        .flex_1()
        .min_h(px(0.0))
        .test_id("welcome")
        .child(view().min_h(relative(1.0)).items_center().justify_center().px_5().py_8().child(column))
}

/// The step `step` sets up `host` with, in the column where the sessions will be.
pub(crate) fn welcome(desk: Desk, step: &'static str, open: Open) -> AnyElement {
    let host = desk.own().unwrap_or_else(|| desk.current());
    let all = steps(desk);
    let at = all.iter().position(|one| *one == step).unwrap_or_default();
    let step_num = at + 1;
    let total = all.len();
    let icons = all
        .iter()
        .map(|key| match *key {
            AGENTS => Icon::Agent,
            HISTORY => Icon::History,
            PROJECTS => Icon::Folder,
            PERMISSIONS => Icon::Shield,
            _ => Icon::Phone,
        })
        .collect::<Vec<_>>();
    let counted = onboarding::trail(&icons, at, move || {
        tr_args("settings.welcome.step_of", &[("step", &step_num), ("total", &total)])
    });
    let done = move || desk.prefs().set_welcomed(step, true);
    match step {
        AGENTS => agents(host, open, counted, done).into_element(),
        HISTORY => history(host, counted, done).into_element(),
        PROJECTS => page(
            counted,
            Tr("settings.welcome.projects.title"),
            Tr("settings.welcome.projects.about"),
            group_of(Tr("settings.projects.folders"), spaced(project_folders(host))),
            Some(projects_foot(host, done)),
        )
        .into_element(),
        PERMISSIONS => page(
            counted,
            Tr("settings.welcome.permissions.title"),
            Tr("settings.welcome.permissions.about"),
            view().child(group_of(Tr("settings.agents.new_sessions"), guardian_setting(desk))).child(permissions(host)),
            Some(foot(Tr("common.continue"), done, None)),
        )
        .into_element(),
        _ => phone(host, counted, done).into_element(),
    }
}

/// Goes on once there is a project to work in; until then the step can only be passed by.
fn projects_foot(host: Host, done: impl Fn() + Copy + 'static) -> impl IntoElement {
    let none = move || host.projects().is_empty();
    foot(move || if none() { tr("common.skip") } else { tr("common.continue") }, done, None)
}

/// A step: where it stands among them, what it asks, its body, and the buttons under it, which
/// stay in sight however much it holds.
fn page<B, F>(
    counted: View,
    title: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    body: impl IntoChild<B>,
    under: impl IntoChild<F>,
) -> impl IntoElement {
    let foot = view()
        .flex_shrink_0()
        .items_center()
        .px_5()
        .py_4()
        .border_t(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(view().w_full().max_w(px(MEASURE)).child(under));
    let head = view().gap_2().child(onboarding::heading(title)).child(note(about));
    let arrives = motion().entering(words_rise());
    let column = view().w_full().max_w(px(MEASURE)).gap_6().bind_motion(&arrives).child(head).child(body);
    let content =
        scroll().flex_1().min_h(px(0.0)).test_id("welcome").child(view().items_center().px_5().py_4().child(column));
    let progress = view()
        .flex_shrink_0()
        .items_center()
        .px_5()
        .pt_6()
        .pb_2()
        .child(view().w_full().max_w(px(MEASURE)).child(counted));
    view().flex_1().min_h(px(0.0)).child(progress).child(content).child(foot)
}

type SkipAction = Option<(Tr, Box<dyn Fn()>)>;

/// The buttons under a step: going on, and passing it by, when it may be.
fn foot(go: impl IntoReactive<SharedString>, on_go: impl Fn() + Copy + 'static, skip: SkipAction) -> impl IntoElement {
    let skip =
        skip.map(|(says, on_skip)| {
            let on_skip = std::rc::Rc::new(on_skip);
            let on_skip_nav = std::rc::Rc::clone(&on_skip);
            button(Variant::Ghost, Size::Md, says)
                .test_id("welcome-skip")
                .on_press(move || on_skip())
                .nav_focus_in_scope(4, 5, false, move || {
                    on_skip_nav();
                    true
                })
        });
    view().flex_row().items_center().justify_end().flex_wrap().gap_2().child(skip).child(
        button(Variant::Primary, Size::Md, go).test_id("welcome-go").on_press(on_go).nav_focus_in_scope(
            4,
            10,
            true,
            move || {
                on_go();
                true
            },
        ),
    )
}

fn agents(host: Host, open: Open, counted: View, done: impl Fn() + Copy + 'static) -> impl IntoElement {
    host.look_settings();
    let settings = move || host.settings().unwrap_or_default();
    let changes = !host.elsewhere();
    let rows = move || agent_rows(&settings(), changes).into_iter().filter(|row| row.key != AGENT_CUSTOM).collect();
    let act = move |key: &SharedString| {
        let agent = settings().agents.into_iter().find(|agent| *agent.id == **key);
        match agent.filter(signs_in).and_then(|agent| agent.sign_ins.first().cloned()) {
            Some(way) => sign_in(host, open, key, &way.id),
            None => host.command(Call::InstallAgent { agent: key.to_string() }),
        }
    };
    let body = move |key: SharedString| {
        let key = stored(key);
        let usual = move || settings().usual_agent() == *key.get();
        let active_path = move || {
            settings()
                .agents
                .into_iter()
                .find(|agent| *agent.id == *key.get() && agent.global_found && !agent.active_path.is_empty())
                .map(|agent| agent.active_path)
                .unwrap_or_default()
        };
        let path_note = when(
            move || !active_path().is_empty(),
            move || note(move || tr_args("settings.welcome.agents.using_own", &[("path", &active_path())])),
        );
        let make_default = when(
            move || !usual(),
            move || {
                view().items_start().child(
                    row_button(Tr("settings.welcome.agents.start_with_it"), false)
                        .on_press(move || host.set("agent", &key.get()))
                        .nav_focus_in_scope(2, 15, false, move || {
                            host.set("agent", &key.get());
                            true
                        }),
                )
            },
        );
        view().gap_2().child(path_note).child(make_default)
    };
    let working = move || settings().agents.iter().any(|agent| agent.found && !agent.disabled);
    let go = move || {
        if working() { tr("common.continue") } else { tr("settings.welcome.agents.install_claude_continue") }
    };
    let go_on = move || {
        if !working() {
            host.command(Call::InstallAgent { agent: "claude-agent-acp".to_owned() });
        }
        done();
    };
    let about = move || tr_args("settings.welcome.agents.about", &[("host", &called(host))]);
    page(
        counted,
        Tr("settings.welcome.agents.title"),
        about,
        agent_list(rows, act, body),
        foot(go, go_on, Some((Tr("common.skip"), Box::new(done)))),
    )
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64)
}

fn since(days: &str) -> u64 {
    match days.parse::<u64>() {
        Ok(days) => now_ms().saturating_sub(days * DAY_MS),
        Err(_) => 0,
    }
}

/// How many sessions a folder holds, by whose app kept them.
fn kept_by(folder: &KeptFolder) -> String {
    let by: Vec<String> = folder.agents.iter().map(|by| format!("{} {}", by.name, by.sessions)).collect();
    by.join(" \u{b7} ")
}

fn window_picks() -> Vec<Pick> {
    [
        ("7", "settings.sessions.import_range.7d"),
        ("30", "settings.sessions.import_range.30d"),
        ("90", "settings.sessions.import_range.90d"),
        ("all", "settings.sessions.import_range.all"),
    ]
    .into_iter()
    .map(|(key, name)| Pick { key: key.into(), name: tr(name), about: SharedString::default() })
    .collect()
}

fn folder_group(
    host: Host,
    kept: impl Fn() -> Option<Vec<KeptFolder>> + Copy + 'static,
    passed: Signal<HashSet<String>>,
) -> impl IntoElement {
    let row = move |folder: ReadSignal<KeptFolder>, index: ReadSignal<usize>| {
        let shown = folder.with_untracked(|folder| host.written(&folder.folder));
        let shown_a11y = shown.clone();
        let name = stored(folder.with_untracked(|folder| folder.folder.clone()));
        let on = move || !passed.with(|passed| name.with(|name| passed.contains(name)));
        let flip = move |on: bool| {
            let name = name.get();
            passed.update(|passed| {
                if on {
                    passed.remove(&name);
                } else {
                    passed.insert(name);
                }
            });
        };
        let says = move || {
            folder.with(|folder| {
                let ago = crate::timeline::ago(host.now_ms(), folder.newest_ms).to_lowercase();
                tr_args("settings.sessions.import_folder_meta", &[("by", &kept_by(folder)), ("ago", &ago)])
            })
        };
        view().child(when(move || index.get() > 0, rule)).child(setting(
            shown,
            says,
            toggle(move || tr_args("settings.sessions.import_folder_a11y", &[("folder", &shown_a11y)]), on, flip),
            false,
        ))
    };
    when(
        move || kept().is_some_and(|all| !all.is_empty()),
        move || {
            group_of(
                Tr("settings.sessions.import_folders_group"),
                each(move || kept().unwrap_or_default(), |folder: &KeptFolder| folder.folder.clone(), row),
            )
        },
    )
}

fn history(host: Host, counted: View, done: impl Fn() + Copy + 'static) -> impl IntoElement {
    host.look_settings();
    let days = signal(SharedString::from(USUAL_DAYS));
    let passed: Signal<HashSet<String>> = signal(HashSet::new());
    let asked = signal(false);
    effect(move || host.look_kept(since(&days.get())));
    let kept = move || host.kept();
    let chosen = move || {
        let passed = passed.get();
        kept().unwrap_or_default().into_iter().filter(|folder| !passed.contains(&folder.folder)).collect::<Vec<_>>()
    };
    let count = move || chosen().iter().map(KeptFolder::sessions).sum::<u32>();
    let bringing = move || host.settings().and_then(|settings| settings.bringing);
    let about = move || match kept() {
        None => tr("settings.welcome.history.looking"),
        Some(all) if all.is_empty() => tr("settings.welcome.history.none"),
        Some(all) => import_summary(&all),
    };
    let keep_new = signal(true);
    let keep = setting(
        Tr("settings.sessions.import_keep_title"),
        Tr("settings.sessions.import_keep_about"),
        toggle(Tr("settings.sessions.import_keep_title"), move || keep_new.get(), move |on| keep_new.set(on)),
        false,
    );
    let folders = folder_group(host, kept, passed);
    let when_from = setting(
        Tr("settings.welcome.history.bring_in"),
        "",
        pick(
            PickStyle::Standard,
            l("settings.welcome.history.bring_in"),
            window_picks,
            move || days.get(),
            || false,
            move |key: &SharedString| days.set(key.clone()),
        ),
        false,
    );
    let progress = when(
        move || bringing().is_some(),
        move || {
            note(move || {
                let now = bringing().unwrap_or_default();
                tr_args("settings.welcome.history.bringing_progress", &[("done", &now.done), ("total", &now.of)])
            })
        },
    );
    let body = view()
        .child(group_of(Tr("settings.nav.sessions"), view().child(when_from).child(rule()).child(keep)))
        .child(folders)
        .child(progress);
    let go = move || match (asked.get(), count()) {
        (true, _) | (false, 0) => tr("common.continue"),
        (false, 1) => tr("settings.welcome.history.bring_one"),
        (false, many) => tr_args("settings.welcome.history.bring_many", &[("count", &many)]),
    };
    let go_on = move || {
        host.set("bring_in_new", if keep_new.get_untracked() { "true" } else { "false" });
        if !asked.get_untracked() && count() > 0 {
            let all = kept().unwrap_or_default();
            let (chosen, passed): (Vec<KeptFolder>, Vec<KeptFolder>) =
                all.into_iter().partition(|folder| !passed.with_untracked(|passed| passed.contains(&folder.folder)));
            let names = |folders: Vec<KeptFolder>| folders.into_iter().map(|folder| folder.folder).collect();
            host.command(Call::BringIn {
                since_ms: since(&days.get_untracked()),
                folders: names(chosen),
                passed: names(passed),
            });
            asked.set(true);
        }
        done();
    };
    page(
        counted,
        Tr("settings.welcome.history.title"),
        about,
        body,
        foot(go, go_on, Some((Tr("common.skip"), Box::new(done)))),
    )
}

fn phone(host: Host, counted: View, done: impl Fn() + Copy + 'static) -> impl IntoElement {
    let devices = Devices {
        devices: move || {
            let paired = |device: icebow_proto::Device| Paired {
                key: device.id.0.into(),
                name: device.name.into(),
                here: device.here,
            };
            host.devices().into_iter().map(paired).collect::<Vec<_>>()
        },
        code: move || host.invited(),
        on_invite: move || host.command(Call::Invite {}),
        on_remove: move |device: &SharedString| {
            host.command(Call::RemoveDevice { device: DeviceId(device.to_string()) })
        },
        on_name: move |device: &SharedString, name: String| {
            host.command(Call::NameDevice { device: DeviceId(device.to_string()), name })
        },
        on_copy: move |long: &icebow_link::Ticket| copy_long(host, long),
    };
    let download = when(
        move || host.invited().is_none() && host.devices().is_empty(),
        || {
            let code = crate::ui::qr_code("https://icebow.dev/download", 132.0, Tr("settings.welcome.phone.download"));
            view().flex_row().items_center().gap_4().mb_6().test_id("welcome-download").child(code).child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_1()
                    .child(crate::ui::label(Tr("settings.welcome.phone.download"), crate::ui::Type::Body))
                    .child(note("icebow.dev/download").selectable(true)),
            )
        },
    );
    let paired = group_of(Tr("settings.paired.devices_group"), spaced(view().mx(px(-6.0)).child(devices.rows())));
    page(
        counted,
        Tr("settings.welcome.phone.title"),
        Tr("settings.welcome.phone.about"),
        view().child(download).child(paired),
        foot(Tr("common.done"), done, None),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Type, label};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[test]
    fn both_computer_choices_fit_and_activate_in_a_narrow_window() {
        #[component]
        fn ChooseComputer() -> impl IntoElement {
            let choice = signal(None);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().child(role_choices(move |local| choice.set(Some(local)))).child(label(
                    move || match choice.get() {
                        Some(true) => "local",
                        Some(false) => "remote",
                        None => "",
                    },
                    Type::Body,
                ))
            })
        }
        let mut config = EngineConfig::new(Root::of::<ChooseComputer>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::geometry::Size::new(Points(360.0), Points(740.0));
        let mut app = Headless::start(config).unwrap();
        for (id, result) in [("id:On this computer", "text:local"), ("id:On another computer", "text:remote")] {
            app.wait_for(id).unwrap();
            let bounds = app.screen().layout(id).unwrap().unwrap().bounds;
            assert!(bounds.origin.x.0 >= 0.0 && bounds.origin.x.0 + bounds.size.width.0 <= 360.0, "{bounds:?}");
            assert!(bounds.size.height.0 >= 44.0 && bounds.origin.y.0 + bounds.size.height.0 <= 740.0, "{bounds:?}");
            app.press(id).unwrap();
            app.wait_for(result).unwrap();
        }
    }

    #[test]
    fn the_projects_step_is_asked_on_a_first_run_only() {
        let all = [AGENTS, HISTORY, PROJECTS, PERMISSIONS, PHONE];
        let after = |done: &'static [&'static str]| due(&all, |step| done.contains(&step));
        assert_eq!(after(&[]), Some(AGENTS));
        assert_eq!(after(&[AGENTS, HISTORY]), Some(PROJECTS));
        assert_eq!(after(&[AGENTS, HISTORY, PROJECTS]), Some(PERMISSIONS));
        assert_eq!(after(&[AGENTS, HISTORY, PERMISSIONS]), Some(PHONE));
        assert_eq!(after(&[AGENTS, HISTORY, PERMISSIONS, PHONE]), None);
    }

    #[test]
    fn footer_stays_pressable_when_step_body_is_tall() {
        #[component]
        fn TallWelcome() -> impl IntoElement {
            let skipped = signal(false);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let body = dynamic(move || {
                    let tall = view().h(px(900.0)).child(label("Tall body", Type::Body));
                    let under =
                        foot("Continue", move || {}, Some((Tr("common.skip"), Box::new(move || skipped.set(true)))));
                    page(
                        onboarding::trail(&[Icon::Agent, Icon::History], 0, "1 of 2"),
                        "Your agents",
                        "About",
                        tall,
                        under,
                    )
                    .into_element()
                });
                let framed = crate::ui::frame(
                    crate::ui::Top::Own(view().h(px(44.0))),
                    view().flex_1(),
                    body,
                    || true,
                    None::<View>,
                    || false,
                    None::<View>,
                    None::<View>,
                    None::<View>,
                );
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(framed)
                    .child(when(move || skipped.get(), move || label("skipped", Type::Body)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<TallWelcome>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::geometry::Size::new(Points(1100.0), Points(718.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:Your agents").unwrap();
        let skip_bounds = app.screen().layout("id:welcome-skip").unwrap().unwrap().bounds;
        assert!(skip_bounds.origin.y.0 + skip_bounds.size.height.0 <= 718.0, "skip off screen: {skip_bounds:?}");
        app.press("id:welcome-skip").unwrap();
        app.wait_for("text:skipped").unwrap();
    }
}
