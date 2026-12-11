use alton_proto::{
    AgentOffer, AgentOption, RoleAccess, RoleContextMode, RoleHookEvent, RoleHookMode, RoleOffer, RoleSpec,
    active_option_name, built_in_role_templates, is_effort_option, is_model_option, match_option_choice,
    resolve_option_display_name, valid_role_handle,
};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::{
    sync,
    workspace::{Open, offline_sync_note},
};
use crate::{
    desk::Desk,
    ui::{
        Corner, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, corner, group_of, kept_field,
        kept_words, label, note, pick, row_button, rule, segmented, setting, spaced,
    },
};

fn save_role_with(desk: Desk, role: ReadSignal<RoleOffer>, mutate: impl FnOnce(&mut RoleSpec)) {
    let current = role.get_untracked();
    let mut spec = current.to_spec();
    mutate(&mut spec);
    sync::save_synced_role(desk, &current.handle, Some(spec));
}

fn matched_agent_offer<'a>(
    agents: &'a [(AgentOffer, Vec<SharedString>)],
    agent: Option<&str>,
) -> Option<&'a (AgentOffer, Vec<SharedString>)> {
    let choice = agent.map(str::trim).filter(|a| !a.is_empty())?;
    agents.iter().find(|(offer, _)| offer.id == choice || offer.name.eq_ignore_ascii_case(choice))
}

fn role_option_choices(option: Option<&AgentOption>, saved: Option<&str>, default_about: &'static str) -> Vec<Pick> {
    let default_name = option
        .map(|opt| active_option_name(opt, &[]))
        .filter(|name| !name.is_empty())
        .map_or_else(|| "Default".to_owned(), |name| format!("Default ({name})"));
    let mut choices = vec![Pick {
        key: SharedString::default(),
        name: SharedString::from(default_name),
        about: default_about.into(),
    }];
    let saved_trimmed = saved.map(str::trim).filter(|s| !s.is_empty());
    let mut has_saved = saved_trimmed.is_none();
    if let Some(opt) = option {
        for choice in &opt.choices {
            if saved_trimmed.is_some_and(|w| {
                choice.value == w || choice.value.eq_ignore_ascii_case(w) || choice.name.eq_ignore_ascii_case(w)
            }) {
                has_saved = true;
            }
            choices.push(Pick {
                key: SharedString::from(choice.value.clone()),
                name: SharedString::from(choice.name.clone()),
                about: SharedString::from(choice.about.clone()),
            });
        }
    }
    if !has_saved && let Some(raw) = saved_trimmed {
        choices.push(Pick {
            key: SharedString::from(raw.to_owned()),
            name: SharedString::from(raw.to_owned()),
            about: "Saved from another computer \u{00b7} falls back to Default if unavailable.".into(),
        });
    }
    choices
}

fn canonical_option_key(option: Option<&AgentOption>, saved: Option<&str>) -> SharedString {
    let Some(raw) = saved.map(str::trim).filter(|s| !s.is_empty()) else {
        return SharedString::default();
    };
    if let Some(opt) = option
        && let Some(choice) = match_option_choice(opt, raw)
    {
        return SharedString::from(choice.value.clone());
    }
    SharedString::from(raw.to_owned())
}

/// Settings → Roles: unified `@role` sidecars synced across paired computers, with their
/// preferred provider, access, context, hooks, and templates to add or restore.
pub(super) fn page(desk: Desk, _open: Open) -> impl IntoElement {
    sync::look_all_settings(desk);
    let roles = move || sync::synced_roles(desk);
    let expanded: Signal<Option<String>> = signal(None);
    let new_handle = signal(String::new());
    let new_label = signal(String::new());
    let new_error = signal(Option::<String>::None);

    let intro = "Type @handle (such as @reviewer, @brainstormer, or @debugger) to run a read-only sidecar in the \
                 Right Stage without switching your main session\u{2019}s provider. Roles sync across your paired \
                 computers and can be edited or deleted freely.";

    let role_card = move |role: ReadSignal<RoleOffer>, _| {
        let handle = role.with_untracked(|r| r.handle.clone());
        let handle_key = stored(handle.clone());
        let template_prompt = stored(
            built_in_role_templates()
                .into_iter()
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
            let (agents, total_hosts) = sync::synced_agents(desk);
            role.with(|r| {
                let matched = matched_agent_offer(&agents, r.agent.as_deref());
                let agent = match r.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                    None => "Auto".to_owned(),
                    Some(choice) => match matched {
                        Some((offer, where_at)) if total_hosts <= 1 || where_at.len() >= total_hosts => {
                            offer.name.clone()
                        }
                        Some((offer, _)) => format!("{} (Auto elsewhere)", offer.name),
                        None => {
                            let name = if r.agent_name.is_empty() { choice } else { r.agent_name.as_str() };
                            format!("{name} (Auto fallback)")
                        }
                    },
                };
                let mut parts = vec![agent];
                if r.agent.as_deref().is_some_and(|a| !a.trim().is_empty()) {
                    let options = matched.map(|(offer, _)| offer.options.as_slice()).unwrap_or(&[]);
                    let model = resolve_option_display_name(options, is_model_option, r.model.as_deref());
                    if !model.is_empty() {
                        parts.push(model);
                    }
                    let effort = resolve_option_display_name(options, is_effort_option, r.effort.as_deref());
                    if !effort.is_empty() {
                        parts.push(effort);
                    }
                }
                let access = if r.access == RoleAccess::ReadOnly { "Read-only" } else { "Workspace" };
                parts.push(access.to_owned());
                SharedString::from(parts.join(" \u{00b7} "))
            })
        };
        let header = crate::ui::pressable()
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
                    .flex_shrink_0()
                    .number_of_lines(1)
                    .text_color(|| theme().muted_foreground),
            );

        let editor = when(is_open, move || {
            let provider_choices = move || {
                let mut choices = vec![Pick {
                    key: SharedString::default(),
                    name: "Auto (another agent)".into(),
                    about: "Picks a different installed agent than the main session.".into(),
                }];
                let (list, total_hosts) = sync::synced_agents(desk);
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
                if !has_current && let Some(id) = current_id {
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
                PickStyle::Standard,
                || "Provider".into(),
                provider_choices,
                move || role.with(|r| SharedString::from(r.agent.clone().unwrap_or_default())),
                || false,
                move |value: &SharedString| {
                    let next = (!value.is_empty()).then(|| value.to_string());
                    save_role_with(desk, role, |s| {
                        if s.agent != next {
                            s.agent = next;
                            s.model = None;
                            s.effort = None;
                        }
                    });
                },
            );

            let pinned_model_option = move || {
                let (agents, _) = sync::synced_agents(desk);
                role.with(|r| {
                    matched_agent_offer(&agents, r.agent.as_deref())
                        .and_then(|(offer, _)| {
                            offer.options.iter().find(|o| is_model_option(o) && !o.choices.is_empty())
                        })
                        .cloned()
                })
            };
            let pinned_effort_option = move || {
                let (agents, _) = sync::synced_agents(desk);
                role.with(|r| {
                    matched_agent_offer(&agents, r.agent.as_deref())
                        .and_then(|(offer, _)| {
                            offer.options.iter().find(|o| is_effort_option(o) && !o.choices.is_empty())
                        })
                        .cloned()
                })
            };

            let model_row = when(
                move || {
                    role.with(|r| r.agent.as_deref().is_some_and(|a| !a.trim().is_empty()))
                        && (pinned_model_option().is_some()
                            || role.with(|r| r.model.as_deref().is_some_and(|m| !m.trim().is_empty())))
                },
                move || {
                    let choices = move || {
                        let opt = pinned_model_option();
                        role.with(|r| {
                            role_option_choices(
                                opt.as_ref(),
                                r.model.as_deref(),
                                "Follows this provider\u{2019}s default model.",
                            )
                        })
                    };
                    let control = pick(
                        PickStyle::Standard,
                        || "Model".into(),
                        choices,
                        move || {
                            let opt = pinned_model_option();
                            role.with(|r| canonical_option_key(opt.as_ref(), r.model.as_deref()))
                        },
                        || false,
                        move |value: &SharedString| {
                            let next = (!value.is_empty()).then(|| value.to_string());
                            save_role_with(desk, role, |s| s.model = next);
                        },
                    );
                    setting("Model", "Leave on Default to follow this provider\u{2019}s default model.", control, false)
                },
            );

            let effort_row = when(
                move || {
                    role.with(|r| r.agent.as_deref().is_some_and(|a| !a.trim().is_empty()))
                        && (pinned_effort_option().is_some()
                            || role.with(|r| r.effort.as_deref().is_some_and(|e| !e.trim().is_empty())))
                },
                move || {
                    let choices = move || {
                        let opt = pinned_effort_option();
                        role.with(|r| {
                            role_option_choices(
                                opt.as_ref(),
                                r.effort.as_deref(),
                                "Follows this provider\u{2019}s default effort.",
                            )
                        })
                    };
                    let control = pick(
                        PickStyle::Standard,
                        || "Effort".into(),
                        choices,
                        move || {
                            let opt = pinned_effort_option();
                            role.with(|r| canonical_option_key(opt.as_ref(), r.effort.as_deref()))
                        },
                        || false,
                        move |value: &SharedString| {
                            let next = (!value.is_empty()).then(|| value.to_string());
                            save_role_with(desk, role, |s| s.effort = next);
                        },
                    );
                    setting(
                        "Effort",
                        "Reasoning effort for this role. Leave on Default to follow the provider.",
                        control,
                        false,
                    )
                },
            );

            let unprobed_note = when(
                move || {
                    let (agents, _) = sync::synced_agents(desk);
                    role.with(|r| {
                        r.agent.as_deref().is_some_and(|a| !a.trim().is_empty())
                            && r.model.is_none()
                            && r.effort.is_none()
                            && matched_agent_offer(&agents, r.agent.as_deref())
                                .is_some_and(|(offer, _)| offer.options.is_empty())
                    })
                },
                || note("Model and effort choices appear here once Alton has heard from this provider."),
            );

            let access_control = segmented(
                "Role access",
                SegmentedStyle::Standard,
                vec![("read_only", None, "Read-only"), ("workspace", None, "Workspace")],
                move || role.with(|r| r.access.as_str()),
                move |choice| {
                    if let Some(access) = RoleAccess::parse(choice) {
                        save_role_with(desk, role, |s| s.access = access);
                    }
                },
            );

            let context_control = segmented(
                "Role context",
                SegmentedStyle::Standard,
                vec![
                    ("diff_and_goal", None, "Diff & goal"),
                    ("repo_only", None, "Repo only"),
                    ("recent_summary", None, "Recent chat"),
                ],
                move || role.with(|r| r.context_mode.as_str()),
                move |choice| {
                    if let Some(mode) = RoleContextMode::parse(choice) {
                        save_role_with(desk, role, |s| s.context_mode = mode);
                    }
                },
            );

            let hook_control = move |event: RoleHookEvent, name: &'static str| {
                segmented(
                    name,
                    SegmentedStyle::Standard,
                    vec![("off", None, "Off"), ("offer", None, "Offer"), ("auto", None, "Run")],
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
                    let control = segmented(
                        "Minimum changed lines",
                        SegmentedStyle::Standard,
                        vec![("0", None, "Any"), ("10", None, "10+ lines"), ("50", None, "50+ lines")],
                        move || {
                            let n =
                                role.with(|r| r.to_spec().hook_min_changed_lines(RoleHookEvent::AfterTurnWithChanges));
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
                        crate::ui::compact(),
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

            let delete_btn = row_button("Delete role", true).on_press(move || {
                let h = handle_key.get();
                expanded.set(None);
                sync::save_synced_role(desk, &h, None);
            });

            let narrow = crate::ui::compact();
            view()
                .gap_3()
                .pt_2()
                .pb_3()
                .child(setting(
                    "Provider",
                    "Auto picks another installed agent for a second opinion. Falls back to Auto if a pinned provider isn\u{2019}t installed on a computer.",
                    provider_control,
                    false,
                ))
                .child(model_row)
                .child(effort_row)
                .child(unprobed_note)
                .child(setting("Access", "Read-only blocks file edits and mutating commands.", access_control, narrow))
                .child(setting("Context", "What Alton packs automatically when invoking this role.", context_control, narrow))
                .child(setting(
                    "After changes",
                    "When a turn of the session changes files: offer a one-tap run, or run it at once.",
                    after_changes,
                    narrow,
                ))
                .child(min_diff)
                .child(setting(
                    "On a plan",
                    "When the session's agent puts forward a plan, before you approve it.",
                    on_plan,
                    narrow,
                ))
                .child(setting(
                    "On CI fail",
                    "When PR Watch sees a check fail on the session's pull request.",
                    on_ci_fail,
                    narrow,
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
            sync::save_synced_role(
                desk,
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
            .min_w(px(130.0))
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
            .min_w(px(130.0))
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
                    .flex_wrap()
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
            .child(view().flex_row().items_center().pt_1().child(
                row_button("Restore defaults", false).on_press(move || sync::restore_default_synced_roles(desk)),
            ))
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

#[cfg(test)]
mod tests {
    use alton_proto::{AgentOption, OptionChoice};

    use super::{canonical_option_key, role_option_choices};

    fn sample_effort_option() -> AgentOption {
        AgentOption {
            id: "reasoning_effort".into(),
            name: "Reasoning".into(),
            category: "thought_level".into(),
            choices: vec![
                OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                OptionChoice { value: "medium".into(), name: "Medium".into(), about: String::new() },
                OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
            ],
            current: "medium".into(),
            chosen: String::new(),
            about: String::new(),
        }
    }

    #[test]
    fn role_option_choices_prepends_provider_default_and_preserves_unknown_synced_values() {
        let opt = sample_effort_option();
        let choices = role_option_choices(Some(&opt), Some("High"), "Follows default.");
        assert_eq!(choices.len(), 4);
        assert_eq!(choices[0].key.as_str(), "");
        assert_eq!(choices[0].name.as_str(), "Default (Medium)");
        assert_eq!(canonical_option_key(Some(&opt), Some("High")).as_str(), "high");
        assert_eq!(canonical_option_key(Some(&opt), None).as_str(), "");

        // Unknown value synced from another computer stays selectable so it can be seen or cleared.
        let with_synced = role_option_choices(Some(&opt), Some("xhigh"), "Follows default.");
        assert_eq!(with_synced.len(), 5);
        assert_eq!(with_synced[4].key.as_str(), "xhigh");
        assert_eq!(canonical_option_key(Some(&opt), Some("xhigh")).as_str(), "xhigh");
    }
}
