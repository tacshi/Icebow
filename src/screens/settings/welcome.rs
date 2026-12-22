//! Setting Icebow up, a step at a time, the first time it opens on a computer: where the person's
//! agents work, the agents themselves, the sessions they had in the agents' own apps, what agents
//! may do on this computer, and a phone. Each step is a part of Settings shown in its turn: any can
//! be passed by, and none is asked twice. A computer that only looks in sets up a new computer it
//! pairs with from here too, but for what only that computer's own screen may allow. Phones and
//! tablets skip this flow and go straight to Sessions (agents and import remain in Settings).

use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

use icebow_proto::{AGENT_CUSTOM, Call, DeviceId, KeptFolder};
use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    agents::{agent_rows, sign_in, signs_in, usual_agent},
    paired::copy_long,
    workspace::{Open, called, permissions},
};
use crate::{
    desk::Desk,
    host::Host,
    ui::{
        Corner, Devices, Icon, NavFocusable, Paired, Pick, PickStyle, Size, Type, Variant, agent_list, button, compact,
        corner, group_of, icon, label, note, pick, row_button, rule, setting, spaced, this_device_label, toggle,
    },
};

const ROLE: &str = "role";
const AGENTS: &str = "agents";
const HISTORY: &str = "history";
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
        return if own.settings().is_some() { vec![AGENTS, HISTORY, PERMISSIONS, PHONE] } else { Vec::new() };
    }
    let host = desk.current();
    let new = host.has_host() && host.settings().is_some() && !host.has_sessions();
    if new { vec![AGENTS, HISTORY] } else { Vec::new() }
}

/// The step to show now, if any is left.
pub(crate) fn step(desk: Desk) -> Option<&'static str> {
    let prefs = desk.prefs();
    steps(desk).into_iter().find(|step| !prefs.welcomed(step))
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
        .child(when(
            move || !host.has_host(),
            || note("Pair a computer first to import sessions from Claude Code and Codex."),
        ))
        .child(when(move || host.has_host(), move || import_body(host)))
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
    let about = move || {
        SharedString::from(match kept() {
            None => "Looking for sessions from Claude Code and Codex\u{2026}".to_owned(),
            Some(all) if all.is_empty() => match imported.get() {
                Some(1) => "Imported 1 session. No other unimported sessions in that time.".to_owned(),
                Some(many) => format!("Imported {many} sessions. No other unimported sessions in that time."),
                None => "No unimported sessions from Claude Code or Codex in that time.".to_owned(),
            },
            Some(all) => format!(
                "{} sessions in {} folders, from Claude Code and Codex. Icebow copies them, and you \
                 can continue each one here with the same agent.",
                all.iter().map(KeptFolder::sessions).sum::<u32>(),
                all.len()
            ),
        })
    };
    let new_ones = move || host.settings().is_some_and(|settings| settings.bring_in_new);
    let keep = setting(
        "Keep bringing in new ones",
        "Sessions you start outside Icebow come in once they go idle.",
        toggle("Keep bringing in new ones", new_ones, move |on| {
            host.set("bring_in_new", if on { "true" } else { "false" })
        }),
        false,
    );
    let when_from = setting(
        "Time range",
        "",
        pick(
            PickStyle::Standard,
            || "Time range".into(),
            window_picks,
            move || days.get(),
            || false,
            move |key: &SharedString| days.set(key.clone()),
        ),
        false,
    );
    let status = move || {
        if let Some(now) = bringing() {
            return SharedString::from(format!("Bringing in {} of {}\u{2026}", now.done, now.of));
        }
        if phase.get() != ImportPhase::Idle {
            return SharedString::from("Starting import\u{2026}");
        }
        if kept().is_none() {
            return SharedString::from("Checking\u{2026}");
        }
        match count() {
            0 => SharedString::from("No sessions selected."),
            _ => SharedString::default(),
        }
    };
    let import_label = move || {
        if busy() {
            return SharedString::from("Importing\u{2026}");
        }
        match count() {
            0 => SharedString::from("Import"),
            1 => SharedString::from("Import 1 session"),
            many => SharedString::from(format!("Import {many} sessions")),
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
    let controls = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            row_button("Refresh", false)
                .test_id("settings-import-refresh")
                .disabled(move || kept().is_none() || busy())
                .on_press(move || {
                    imported.set(None);
                    host.look_kept(since(&days.get_untracked()));
                })
                .nav_focus_in_scope_when(
                    2,
                    20,
                    false,
                    move || kept().is_some() && !busy(),
                    move || {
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
    let action_row = setting("Import", status, controls, true);
    view()
        .child(view().mb_6().child(note(about)))
        .child(group_of("Automatic", keep))
        .child(group_of("Earlier sessions", view().child(when_from).child(rule()).child(action_row)))
        .child(folder_group(host, kept, passed))
}

/// The first question on a computer Icebow has never run on: whether the agents work here or on
/// another computer this one only looks in on.
pub(crate) fn role(desk: Desk) -> impl IntoElement {
    let here = role_card(
        art_here(),
        this_device_label(),
        "Agents run here. Your phone and other computers can watch and steer them.",
        move || {
            desk.prefs().set_welcomed(ROLE, true);
            desk.set_local_host(true);
        },
    );
    let there = role_card(
        art_there(),
        "On another computer",
        "This computer only connects to it, like your phone. Nothing runs here.",
        move || {
            desk.prefs().set_welcomed(ROLE, true);
            desk.set_local_host(false);
        },
    );
    let cards = if compact() { view().gap_3() } else { view().flex_row().gap_4() };
    view().flex_1().min_h(px(0.0)).child(asked(
        None,
        "Where will your agents work?",
        "You can change this any time in Settings \u{203a} General.",
        cards.child(here).child(there),
    ))
}

fn role_card(
    art: impl IntoElement + 'static,
    name: &'static str,
    about: &'static str,
    chosen: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    crate::ui::pressable()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .px_5()
        .py_6()
        .rounded(|| corner(Corner::Large))
        .border_1()
        .border_color(|| theme().border)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .accessibility_label(move || Some(SharedString::from(format!("{name}. {about}"))))
        .test_id(name)
        .on_press(chosen)
        .nav_focus_in_scope(2, 10, false, move || {
            chosen();
            true
        })
        .child(view().h(px(56.0)).justify_center().child(art))
        .child(label(name, Type::Title).font_weight(FontWeight::SEMIBOLD))
        .child(note(about).text_center())
}

/// A computer with its agents in it.
fn art_here() -> impl IntoElement {
    let agents = view()
        .absolute()
        .bottom(px(-6.0))
        .right(px(-26.0))
        .flex_row()
        .gap_0p5()
        .px_1()
        .py_0p5()
        .rounded_full()
        .bg(|| theme().background)
        .child(icon(Icon::Agent, 16.0).text_color(|| theme().primary))
        .child(icon(Icon::Agent, 16.0).text_color(|| theme().primary));
    view().child(icon(Icon::Computer, 44.0)).child(agents)
}

/// A computer looking in on another, where the agents are.
fn art_there() -> impl IntoElement {
    let far = view().child(icon(Icon::Computer, 44.0)).child(
        view()
            .absolute()
            .bottom(px(-6.0))
            .right(px(-16.0))
            .px_1()
            .py_0p5()
            .rounded_full()
            .bg(|| theme().background)
            .child(icon(Icon::Agent, 16.0).text_color(|| theme().primary)),
    );
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(icon(Icon::Computer, 32.0).text_color(|| theme().muted_foreground))
        .child(icon(Icon::ChevronRight, 16.0).text_color(|| theme().muted_foreground))
        .child(far)
}

/// The step `step` sets up `host` with, in the column where the sessions will be.
pub(crate) fn welcome(desk: Desk, step: &'static str, open: Open) -> AnyElement {
    let host = desk.own().unwrap_or_else(|| desk.current());
    let all = steps(desk);
    let at = all.iter().position(|one| *one == step).unwrap_or_default();
    let counted = Some(SharedString::from(format!("{} of {}", at + 1, all.len())));
    let done = move || desk.prefs().set_welcomed(step, true);
    match step {
        AGENTS => agents(host, open, counted, done).into_element(),
        HISTORY => history(host, counted, done).into_element(),
        PERMISSIONS => {
            let any = move || {
                host.permissions()
                    .is_some_and(|stand| stand.needed.iter().any(|one| one.askable && one.allowed == Some(true)))
            };
            let go = move || SharedString::from(if any() { "Continue" } else { "Skip for now" });
            page(
                counted,
                "Let agents use this computer",
                "All optional: agents can already write code and run commands. If you pass these by, an agent asks \
                 you, here or on your phone, the first time it needs one.",
                permissions(host),
                Some(foot(go, done, None)),
            )
            .into_element()
        }
        _ => phone(host, counted, done).into_element(),
    }
}

/// What a step asks and its body, scrolling.
fn asked<B>(
    counted: Option<SharedString>,
    title: &'static str,
    about: impl IntoReactive<SharedString>,
    body: impl IntoChild<B>,
) -> impl IntoElement {
    let head = view()
        .gap_1p5()
        .child(counted.map(|counted| label(counted, Type::Meta).text_color(|| theme().muted_foreground)))
        .child(label(title, Type::Head).font_weight(FontWeight::SEMIBOLD))
        .child(note(about));
    let column = view().w_full().max_w(px(MEASURE)).gap_6().child(head).child(body);
    scroll()
        .flex_1()
        .min_h(px(0.0))
        .test_id("welcome")
        .child(view().min_h(relative(1.0)).items_center().justify_center().px_5().py_10().child(column))
}

/// A step: where it stands among them, what it asks, its body, and the buttons under it, which
/// stay in sight however much it holds.
fn page<B, F>(
    counted: Option<SharedString>,
    title: &'static str,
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
        .border_color(|| theme().border)
        .child(view().w_full().max_w(px(MEASURE)).child(under));
    view().flex_1().min_h(px(0.0)).child(asked(counted, title, about, body)).child(foot)
}

type SkipAction = Option<(&'static str, Box<dyn Fn()>)>;

/// The buttons under a step: going on, and passing it by, when it may be.
fn foot(go: impl IntoReactive<SharedString>, on_go: impl Fn() + Copy + 'static, skip: SkipAction) -> impl IntoElement {
    let skip =
        skip.map(|(says, on_skip)| {
            let on_skip = std::rc::Rc::new(on_skip);
            let on_skip_nav = std::rc::Rc::clone(&on_skip);
            button(Variant::Default, Size::Md, says)
                .test_id("welcome-skip")
                .on_press(move || on_skip())
                .nav_focus_in_scope(4, 20, false, move || {
                    on_skip_nav();
                    true
                })
        });
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .child(button(Variant::Primary, Size::Md, go).test_id("welcome-go").on_press(on_go).nav_focus_in_scope(
            4,
            10,
            true,
            move || {
                on_go();
                true
            },
        ))
        .child(skip)
}

fn agents(host: Host, open: Open, counted: Option<SharedString>, done: impl Fn() + Copy + 'static) -> impl IntoElement {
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
        let usual = move || usual_agent(&settings()) == *key.get();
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
            move || note(move || SharedString::from(format!("Using your own install: {}", active_path()))),
        );
        let make_default = when(
            move || !usual(),
            move || {
                view().items_start().child(
                    row_button("Start new sessions with it", false)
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
    let go = move || SharedString::from(if working() { "Continue" } else { "Install Claude Code and continue" });
    let go_on = move || {
        if !working() {
            host.command(Call::InstallAgent { agent: "claude-agent-acp".to_owned() });
        }
        done();
    };
    let about = move || {
        SharedString::from(format!(
            "Icebow uses your globally installed agents on {} first, or installs its own copy in one tap. \
             Sign in to each the way you would in a terminal, and adjust install sources anytime in Settings.",
            called(host)
        ))
    };
    page(counted, "Your agents", about, agent_list(rows, act, body), foot(go, go_on, Some(("Skip", Box::new(done)))))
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
    [("7", "Last 7 days"), ("30", "Last 30 days"), ("90", "Last 90 days"), ("all", "Everything")]
        .into_iter()
        .map(|(key, name)| Pick { key: key.into(), name: name.into(), about: SharedString::default() })
        .collect()
}

fn folder_group(
    host: Host,
    kept: impl Fn() -> Option<Vec<KeptFolder>> + Copy + 'static,
    passed: Signal<HashSet<String>>,
) -> impl IntoElement {
    let row = move |folder: ReadSignal<KeptFolder>, index: ReadSignal<usize>| {
        let shown = folder.with_untracked(|folder| host.written(&folder.folder));
        let toggle_name = SharedString::from(format!("Bring in {shown}"));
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
                SharedString::from(format!("{} \u{b7} last {ago}", kept_by(folder)))
            })
        };
        view().child(when(move || index.get() > 0, rule)).child(setting(
            shown,
            says,
            toggle(toggle_name, on, flip),
            false,
        ))
    };
    when(
        move || kept().is_some_and(|all| !all.is_empty()),
        move || {
            group_of(
                "Folders",
                each(move || kept().unwrap_or_default(), |folder: &KeptFolder| folder.folder.clone(), row),
            )
        },
    )
}

fn history(host: Host, counted: Option<SharedString>, done: impl Fn() + Copy + 'static) -> impl IntoElement {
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
    let about = move || {
        SharedString::from(match kept() {
            None => "Looking for the sessions you had in Claude Code and Codex\u{2026}".to_owned(),
            Some(all) if all.is_empty() => {
                "No sessions from Claude Code or Codex in that time. New ones can still come in.".to_owned()
            }
            Some(all) => format!(
                "{} sessions in {} folders, from Claude Code and Codex. Icebow copies them, and you \
                 can continue each one here with the same agent.",
                all.iter().map(KeptFolder::sessions).sum::<u32>(),
                all.len()
            ),
        })
    };
    let keep_new = signal(true);
    let keep = setting(
        "Keep bringing in new ones",
        "Sessions you start outside Icebow come in once they go idle.",
        toggle("Keep bringing in new ones", move || keep_new.get(), move |on| keep_new.set(on)),
        false,
    );
    let folders = folder_group(host, kept, passed);
    let when_from = setting(
        "Bring in",
        "",
        pick(
            PickStyle::Standard,
            || "Bring in".into(),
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
                SharedString::from(format!("Bringing in {} of {}\u{2026}", now.done, now.of))
            })
        },
    );
    let body = view()
        .child(group_of("Sessions", view().child(when_from).child(rule()).child(keep)))
        .child(folders)
        .child(progress);
    let go = move || {
        SharedString::from(match (asked.get(), count()) {
            (true, _) | (false, 0) => "Continue".to_owned(),
            (false, 1) => "Bring in 1 session".to_owned(),
            (false, many) => format!("Bring in {many} sessions"),
        })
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
    page(counted, "Pick up where you left off", about, body, foot(go, go_on, Some(("Skip", Box::new(done)))))
}

fn phone(host: Host, counted: Option<SharedString>, done: impl Fn() + Copy + 'static) -> impl IntoElement {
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
    page(
        counted,
        "Take it with you",
        "Open Icebow on your phone and pair it with this computer: it sees your sessions from anywhere, and tells \
         you when one needs you.",
        group_of("Phones and other devices", spaced(view().mx(px(-6.0)).child(devices.rows()))),
        foot("Done", done, None),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footer_stays_pressable_when_step_body_is_tall() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn TallWelcome() -> impl IntoElement {
            let skipped = signal(false);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let body = dynamic(move || {
                    let tall = view().h(px(900.0)).child(label("Tall body", Type::Body));
                    let under = foot("Continue", move || {}, Some(("Skip", Box::new(move || skipped.set(true)))));
                    page(Some("1 of 4".into()), "Your agents", "About", tall, under).into_element()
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
