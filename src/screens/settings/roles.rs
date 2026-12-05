use gannet_proto::{
    RoleAccess, RoleContextMode, RoleHookEvent, RoleHookMode, RoleOffer, RoleSpec, built_in_role_templates,
    optional_role_templates, valid_role_handle,
};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::{Open, offline_sync_note};
use crate::{
    desk::Desk,
    ui::{
        Corner, Pick, STRONG, Size, Type, Variant, button, corner, danger_row_button, group_of, kept_field, kept_words,
        label, note, pick, row_button, rule, segmented_words, setting, spaced,
    },
};

fn save_role_with(desk: Desk, role: ReadSignal<RoleOffer>, mutate: impl FnOnce(&mut RoleSpec)) {
    let current = role.get_untracked();
    let mut spec = current.to_spec();
    mutate(&mut spec);
    desk.save_synced_role(&current.handle, Some(spec));
}

/// Settings → Roles: unified `@role` sidecars synced across paired computers, with their
/// preferred provider, access, context, hooks, and templates to add or restore.
pub(super) fn page(desk: Desk, _open: Open) -> impl IntoElement {
    desk.look_all_settings();
    let roles = move || desk.synced_roles();
    let expanded: Signal<Option<String>> = signal(None);
    let new_handle = signal(String::new());
    let new_label = signal(String::new());
    let new_error = signal(Option::<String>::None);

    let intro = "Type @handle (such as @reviewer or @brainstormer) to run a read-only sidecar in the Right Stage \
                 without switching your main session\u{2019}s provider. Roles sync across your paired computers \
                 and can be edited or deleted freely.";

    let role_card = move |role: ReadSignal<RoleOffer>, _| {
        let handle = role.with_untracked(|r| r.handle.clone());
        let handle_key = stored(handle.clone());
        let template_prompt = stored(
            built_in_role_templates()
                .into_iter()
                .chain(optional_role_templates())
                .find(|(h, _)| *h == handle)
                .map(|(_, spec)| SharedString::from(spec.system_prompt))
                .unwrap_or_default(),
        );
        let is_open = move || expanded.with(|cur| cur.as_deref() == Some(handle_key.get().as_str()));
        let toggle_open = move || {
            let h = handle_key.get();
            expanded.update(|cur| {
                if cur.as_deref() == Some(h.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(h);
                }
            });
        };
        let title = move || role.with(|r| SharedString::from(format!("@{} \u{00b7} {}", r.handle, r.label)));
        let summary = move || {
            let (agents, total_hosts) = desk.synced_agents();
            role.with(|r| {
                let agent = match r.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                    None => "Auto".to_owned(),
                    Some(choice) => {
                        match agents
                            .iter()
                            .find(|(offer, _)| offer.id == choice || offer.name.eq_ignore_ascii_case(choice))
                        {
                            Some((offer, where_at)) if total_hosts <= 1 || where_at.len() >= total_hosts => {
                                offer.name.clone()
                            }
                            Some((offer, _)) => format!("{} (Auto elsewhere)", offer.name),
                            None => {
                                let name = if r.agent_name.is_empty() { choice } else { r.agent_name.as_str() };
                                format!("{name} (Auto fallback)")
                            }
                        }
                    }
                };
                let access = if r.access == RoleAccess::ReadOnly { "Read-only" } else { "Workspace" };
                SharedString::from(format!("{agent} \u{00b7} {access}"))
            })
        };
        let header = nsh_base::button()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .py_2()
            .test_id(&format!("settings-role-{handle}"))
            .on_press(toggle_open)
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(label(title, Type::Step).font_weight(STRONG))
                    .child(label(summary, Type::Micro).text_color(|| theme().muted_foreground)),
            )
            .child(
                label(move || if is_open() { "Hide" } else { "Edit" }, Type::Meta)
                    .text_color(|| theme().muted_foreground),
            );

        let editor = when(is_open, move || {
            let provider_choices = move || {
                let mut choices = vec![Pick {
                    key: SharedString::default(),
                    name: "Auto (another agent)".into(),
                    about: "Picks a different installed agent than the main session.".into(),
                }];
                let (list, total_hosts) = desk.synced_agents();
                let current_id = role.with(|r| r.agent.clone());
                let mut has_current = current_id.is_none();
                for (offer, where_at) in list {
                    if current_id.as_deref() == Some(offer.id.as_str()) {
                        has_current = true;
                    }
                    let about = if total_hosts > 1 && where_at.len() < total_hosts {
                        let names = where_at.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                        SharedString::from(format!("On {names} \u{00b7} falls back to Auto elsewhere"))
                    } else {
                        SharedString::default()
                    };
                    choices.push(Pick {
                        key: SharedString::from(offer.id),
                        name: SharedString::from(offer.name),
                        about,
                    });
                }
                if !has_current
                    && let Some(id) = current_id
                {
                    let name = role.with(|r| {
                        if r.agent_name.is_empty() {
                            format!("{id} (Auto fallback)")
                        } else {
                            format!("{} (Auto fallback)", r.agent_name)
                        }
                    });
                    choices.push(Pick {
                        key: SharedString::from(id),
                        name: SharedString::from(name),
                        about: "Not installed on connected computers \u{00b7} falls back to Auto.".into(),
                    });
                }
                choices
            };
            let provider_control = pick(
                || "Provider".into(),
                provider_choices,
                move || role.with(|r| SharedString::from(r.agent.clone().unwrap_or_default())),
                move |value: &SharedString| {
                    let next = (!value.is_empty()).then(|| value.to_string());
                    save_role_with(desk, role, |s| s.agent = next);
                },
            );

            let access_control = segmented_words(
                "Role access",
                vec![("read_only", "Read-only"), ("workspace", "Workspace")],
                move || role.with(|r| r.access.as_str()),
                move |choice| {
                    if let Some(access) = RoleAccess::parse(choice) {
                        save_role_with(desk, role, |s| s.access = access);
                    }
                },
            );

            let context_control = segmented_words(
                "Role context",
                vec![("diff_and_goal", "Diff & goal"), ("repo_only", "Repo only"), ("recent_summary", "Recent chat")],
                move || role.with(|r| r.context_mode.as_str()),
                move |choice| {
                    if let Some(mode) = RoleContextMode::parse(choice) {
                        save_role_with(desk, role, |s| s.context_mode = mode);
                    }
                },
            );

            let hook_control = move |event: RoleHookEvent, name: &'static str| {
                segmented_words(
                    name,
                    vec![("off", "Off"), ("offer", "Offer"), ("auto", "Run")],
                    move || {
                        let mode = role.with(|r| r.to_spec().hook_mode(event));
                        match mode {
                            RoleHookMode::Off => "off",
                            RoleHookMode::Offer => "offer",
                            RoleHookMode::Auto => "auto",
                        }
                    },
                    move |choice| {
                        if let Some(mode) = RoleHookMode::parse(choice) {
                            save_role_with(desk, role, |s| s.set_hook(event, mode));
                        }
                    },
                )
            };
            let after_changes = hook_control(RoleHookEvent::AfterTurnWithChanges, "After a turn changes files");
            let on_plan = hook_control(RoleHookEvent::OnPlanProposal, "When the agent puts forward a plan");
            let on_ci_fail = hook_control(RoleHookEvent::OnCiFail, "When CI fails on the session's PR");
            let min_diff = when(
                move || role.with(|r| r.to_spec().hook_mode(RoleHookEvent::AfterTurnWithChanges) != RoleHookMode::Off),
                move || {
                    let control = segmented_words(
                        "Minimum changed lines",
                        vec![("0", "Any"), ("10", "10+ lines"), ("50", "50+ lines")],
                        move || {
                            let n = role.with(|r| r.to_spec().hook_min_changed_lines(RoleHookEvent::AfterTurnWithChanges));
                            if n >= 50 {
                                "50"
                            } else if n >= 10 {
                                "10"
                            } else {
                                "0"
                            }
                        },
                        move |choice| {
                            if let Ok(lines) = choice.parse::<u32>() {
                                save_role_with(desk, role, |s| {
                                    s.set_hook_min_changed_lines(RoleHookEvent::AfterTurnWithChanges, lines)
                                });
                            }
                        },
                    );
                    setting(
                        "Minimum diff",
                        "Skip tiny edits so the role only triggers on meaningful changes.",
                        control,
                    )
                },
            );

            let prompt_field = kept_words(
                "Role instructions".into(),
                move || role.with(|r| SharedString::from(r.system_prompt.clone())),
                move || template_prompt.get(),
                "Instructions telling this role how to inspect and respond",
                move |text| save_role_with(desk, role, |s| s.system_prompt = text),
            );

            let default_ask = kept_field(
                "Default prompt",
                move || role.with(|r| SharedString::from(r.default_ask.clone())),
                "Used when you send a bare @role",
                false,
                move |text| save_role_with(desk, role, |s| s.default_ask = text),
            );

            let delete_btn = danger_row_button("Delete role").on_press(move || {
                let h = handle_key.get();
                expanded.set(None);
                desk.save_synced_role(&h, None);
            });

            view()
                .gap_3()
                .pt_2()
                .pb_3()
                .child(setting(
                    "Provider",
                    "Auto picks another installed agent for a second opinion. Falls back to Auto if a pinned provider isn\u{2019}t installed on a computer.",
                    provider_control,
                ))
                .child(setting("Access", "Read-only blocks file edits and mutating commands.", access_control))
                .child(setting("Context", "What Gannet packs automatically when invoking this role.", context_control))
                .child(setting(
                    "After changes",
                    "When a turn of the session changes files: offer a one-tap run, or run it at once.",
                    after_changes,
                ))
                .child(min_diff)
                .child(setting(
                    "On a plan",
                    "When the session's agent puts forward a plan, before you approve it.",
                    on_plan,
                ))
                .child(setting(
                    "On CI fail",
                    "When PR Watch sees a check fail on the session's pull request.",
                    on_ci_fail,
                ))
                .child(
                    view().gap_1p5().child(label("Default prompt", Type::Meta).font_weight(STRONG)).child(default_ask),
                )
                .child(
                    view().gap_1p5().child(label("System prompt", Type::Meta).font_weight(STRONG)).child(prompt_field),
                )
                .child(view().flex_row().justify_end().child(delete_btn))
        });

        view().child(header).child(editor).child(rule())
    };

    let missing_templates = move || {
        let existing: Vec<String> = roles().into_iter().map(|r| r.handle).collect();
        built_in_role_templates()
            .into_iter()
            .chain(optional_role_templates())
            .filter(|(h, _)| !existing.contains(h))
            .collect::<Vec<_>>()
    };

    let add_role_form = {
        let submit = move || {
            let raw = new_handle.get_untracked().trim().trim_start_matches('@').to_ascii_lowercase();
            if !valid_role_handle(&raw) {
                new_error.set(Some(
                    "Use 1\u{2013}32 lowercase letters, digits, '-' or '_', starting with a letter (not w12).".into(),
                ));
                return;
            }
            let lbl = new_label.get_untracked().trim().to_owned();
            new_error.set(None);
            desk.save_synced_role(
                &raw,
                Some(RoleSpec {
                    label: lbl,
                    access: RoleAccess::ReadOnly,
                    context_mode: RoleContextMode::DiffAndGoal,
                    ..RoleSpec::default()
                }),
            );
            expanded.set(Some(raw));
            new_handle.set(String::new());
            new_label.set(String::new());
        };
        let handle_input = input()
            .value(move || new_handle.get())
            .on_change(move |t: &str| new_handle.set(t.to_owned()))
            .on_submit(move |_: &str| submit())
            .placeholder("handle (e.g. security)")
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label("New role handle")
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .flex_1()
            .min_w(px(0.0))
            .h(px(34.0))
            .px_3()
            .rounded(|| corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card);
        let label_input = input()
            .value(move || new_label.get())
            .on_change(move |t: &str| new_label.set(t.to_owned()))
            .on_submit(move |_: &str| submit())
            .placeholder("Display label (optional)")
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label("New role label")
            .flex_1()
            .min_w(px(0.0))
            .h(px(34.0))
            .px_3()
            .rounded(|| corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card);
        view()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(handle_input)
                    .child(label_input)
                    .child(button(Variant::Primary, Size::Md, "Add role").on_press(submit)),
            )
            .child(when(
                move || new_error.with(Option::is_some),
                move || {
                    label(move || SharedString::from(new_error.get().unwrap_or_default()), Type::Micro)
                        .text_color(|| theme().destructive)
                },
            ))
            .child(dynamic(move || {
                let missing = missing_templates();
                let mut actions: Vec<AnyElement> = missing
                    .into_iter()
                    .map(|(h, spec)| {
                        let caption = format!("Add @{} template", h);
                        button(Variant::Default, Size::Sm, caption)
                            .on_press(move || desk.save_synced_role(&h, Some(spec.clone())))
                            .into_element()
                    })
                    .collect();
                actions.push(
                    row_button("Restore defaults")
                        .on_press(move || desk.restore_default_synced_roles())
                        .into_element(),
                );
                view().flex_row().flex_wrap().items_center().gap_2().pt_1().children(actions).into_element()
            }))
    };

    view()
        .child(view().mb_6().gap_2().child(note(intro)).child(offline_sync_note(desk)))
        .child(group_of(
            "Configured roles",
            spaced(
                view()
                    .child(when(
                        move || roles().is_empty(),
                        || note("No roles configured. Add a custom role below or restore built-in templates."),
                    ))
                    .child(each(roles, |r| r.handle.clone(), role_card)),
            ),
        ))
        .child(group_of("Add role", spaced(add_role_form)))
}
