use super::*;

fn sample_computers() -> Vec<Computer> {
    vec![
        Computer {
            key: "pc".into(),
            name: "ROCKYPC".into(),
            here: true,
            says: "Connected".into(),
            match_note: None,
            chosen: true,
            browsed: false,
            places: vec![
                Place {
                    key: "p1".into(),
                    name: "Icebow".into(),
                    path: "C:/Code/Icebow".into(),
                    repository: true,
                    chosen: true,
                },
                Place {
                    key: "p2".into(),
                    name: "Leaflet".into(),
                    path: "C:/Code/Leaflet".into(),
                    repository: true,
                    chosen: false,
                },
            ],
        },
        Computer {
            key: "mac".into(),
            name: "This Mac".into(),
            here: true,
            says: "".into(),
            match_note: None,
            chosen: false,
            browsed: true,
            places: vec![
                Place {
                    key: "m1".into(),
                    name: "Icebow".into(),
                    path: "~/Code/personal/rust/Icebow".into(),
                    repository: true,
                    chosen: false,
                },
                Place {
                    key: "m2".into(),
                    name: "MirrorPhone".into(),
                    path: "~/Code/personal/swift/MirrorPhone".into(),
                    repository: true,
                    chosen: false,
                },
            ],
        },
    ]
}

#[test]
fn visible_entries_scopes_to_active_device_and_searches_across_devices() {
    let computers = sample_computers();

    // Empty query shows only the active device's folders unless `include_other_devices` is set.
    let (active, other) = visible_entries(&computers, "", false);
    assert_eq!(active.len(), 2);
    assert!(active.iter().all(|e| e.computer_key == "pc"));
    assert!(other.is_empty());

    let (active_all, other_all) = visible_entries(&computers, "", true);
    assert_eq!(active_all.len(), 2);
    assert_eq!(other_all.len(), 2);
    assert!(other_all.iter().all(|e| e.computer_key == "mac"));

    // Query matching both devices splits into active first, then other devices.
    let (active, other) = visible_entries(&computers, "ice", false);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].computer_name, "ROCKYPC");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].computer_name, "This Mac");

    // Query matching path on another device finds it under other devices.
    let (active, other) = visible_entries(&computers, "swift mirror", false);
    assert!(active.is_empty());
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].place.name, "MirrorPhone");
    assert_eq!(other[0].computer_name, "This Mac");
}

#[component]
fn PickerBench() -> impl IntoElement {
    let computers = signal(sample_computers());
    let listed = signal(false);

    let on_choose = move |computer_key: &SharedString| {
        let target = computer_key.clone();
        computers.update(|list| {
            for c in list.iter_mut() {
                c.chosen = c.key == target;
            }
        });
    };
    let on_pick = move |computer_key: &SharedString, place_key: &SharedString| {
        let ckey = computer_key.clone();
        let pkey = place_key.clone();
        computers.update(|list| {
            for c in list.iter_mut() {
                c.chosen = c.key == ckey;
                for p in c.places.iter_mut() {
                    p.chosen = c.key == ckey && p.key == pkey;
                }
            }
        });
    };
    let on_toggle = move |computer_key: &SharedString, place_key: &SharedString| {
        let ckey = computer_key.clone();
        let pkey = place_key.clone();
        computers.update(|list| {
            for c in list.iter_mut() {
                c.chosen = c.key == ckey;
                if c.key == ckey {
                    for p in c.places.iter_mut() {
                        if p.key == pkey {
                            p.chosen = !p.chosen;
                        }
                    }
                }
            }
        });
    };

    let content = move || {
        let trigger = nsh_base::button().test_id("open-where").child(text(move || {
            computers.with(|list| {
                let active = active_computer(list);
                let device = active.map(|c| c.name.as_str()).unwrap_or("");
                let picked = active
                    .map(|c| {
                        c.places.iter().filter(|p| p.chosen).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                    })
                    .unwrap_or_default();
                SharedString::from(format!("Where: {device} [{picked}]"))
            })
        }));

        let on_chat = move || {
            computers.update(|list| {
                if let Some(active) = list.iter_mut().find(|c| c.chosen) {
                    for p in active.places.iter_mut() {
                        p.chosen = false;
                    }
                }
            });
        };
        let picker = WherePicker {
            computers: move || computers.get(),
            on_choose,
            on_pick,
            on_toggle,
            on_chat,
            on_add: || {},
            browser: FolderBrowser { listing: || None, on_open: |_| {}, on_take: |_| {} },
            listed,
            all_devices: None,
            cloud: None,
        };

        view().size_full().p_6().items_start().justify_end().child(picker.build(trigger))
    };
    nsh_core::element::desktop::window().id("main").open(true).content(content)
}

#[test]
fn where_picker_swaps_devices_and_searches_across_devices() {
    let mut app = bench();
    // Default view shows ROCKYPC's section header and folders, with an inline button to expand
    // other computers' projects without needing to type a search query.
    app.wait_for("text:ROCKYPC \u{00B7} 2").unwrap();
    app.wait_for("id:where-show-other-devices").unwrap();
    app.wait_for("label:Leaflet").unwrap();
    assert_eq!(app.screen().count("label:MirrorPhone").unwrap(), 0);

    // Expanding other computers reveals This Mac's folders directly below ROCKYPC's.
    app.press("id:where-show-other-devices").unwrap();
    app.wait_for("label:MirrorPhone, This Mac").unwrap();

    // Tap the device pill to swap in the Devices view, then switch to This Mac (which resets
    // back to single-computer scope).
    app.press("id:where-device").unwrap();
    app.wait_for("label:ROCKYPC, chosen").unwrap();
    app.wait_for("label:This Mac").unwrap();
    app.press("label:This Mac").unwrap();

    // Returns to folder list scoped to This Mac.
    app.wait_for("label:MirrorPhone").unwrap();
    assert_eq!(app.screen().count("label:Leaflet").unwrap(), 0);

    // Cross-device search finds Leaflet on ROCKYPC while viewing This Mac; other-device rows
    // have no `+` button since a session runs on one computer.
    app.type_text("label:Search folders", "leaf").unwrap();
    app.wait_for("text:/^Other devices/").unwrap();
    app.wait_for("label:Leaflet, ROCKYPC").unwrap();
    assert_eq!(app.screen().count("label:Also work in Leaflet").unwrap(), 0);

    // Clicking it switches to ROCKYPC, replaces selection with only Leaflet, and closes.
    app.press("label:Leaflet, ROCKYPC").unwrap();
    app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
    app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();

    // Reopening shows only Leaflet chosen (Icebow was replaced).
    app.press("id:open-where").unwrap();
    app.wait_for("label:Leaflet, chosen").unwrap();
    assert_eq!(app.screen().count("label:Icebow, chosen").unwrap(), 0);
}

fn bench() -> nsh_testing::Headless {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};

    let mut config = EngineConfig::new(Root::of::<PickerBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(800.0), height: px(600.0) };
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("id:open-where").unwrap();
    app.press("id:open-where").unwrap();
    app.wait_for("label:Icebow, chosen").unwrap();
    app
}

#[test]
fn where_picker_search_shows_hidden_selection_and_row_click_switches() {
    let mut app = bench();

    // When only Icebow is chosen and visible, no selected strip is needed.
    assert_eq!(app.screen().count("id:where-selected").unwrap(), 0);

    // Searching "leaf" filters out Icebow, so the Selected strip keeps Icebow visible.
    app.type_text("label:Search folders", "leaf").unwrap();
    app.wait_for("id:where-selected").unwrap();
    app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();

    // Pressing Leaflet's row switches directly to Leaflet and closes the popover.
    app.press("label:Leaflet").unwrap();
    app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
    app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn where_picker_plus_adds_without_closing_and_selected_strip_unselects() {
    let mut app = bench();

    // Clicking `+` on Leaflet adds it alongside Icebow and keeps the popover open.
    app.wait_for("label:Also work in Leaflet").unwrap();
    app.press("label:Also work in Leaflet").unwrap();
    app.wait_for("text:Where: ROCKYPC [Icebow, Leaflet]").unwrap();
    app.wait_for("label:Icebow, chosen").unwrap();
    app.wait_for("label:Leaflet, chosen").unwrap();

    // With 2 folders chosen, the Selected strip shows both as removable chips.
    app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();
    app.wait_for("id:where-selected >> label:Unselect Leaflet").unwrap();

    // Removing Icebow from the Selected strip leaves only Leaflet and hides the strip again.
    app.press("id:where-selected >> label:Unselect Icebow").unwrap();
    app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
    app.wait_for_gone("id:where-selected", std::time::Duration::from_secs(2)).unwrap();
    app.wait_for("label:Also work in Icebow").unwrap();
}

#[test]
fn where_picker_enter_switches_and_closes_while_unhighlighted_enter_does_nothing() {
    let mut app = bench();

    // Nothing is highlighted before anything is typed, so Enter leaves the folders as they are
    // and keeps the popover open.
    app.submit("label:Search folders").unwrap();
    app.wait_for("label:Icebow, chosen").unwrap();
    app.wait_for("label:Leaflet").unwrap();

    // Typing highlights the first match, MirrorPhone on This Mac: Enter switches to it and
    // closes the popover.
    app.type_text("label:Search folders", "mirror").unwrap();
    app.wait_for("label:MirrorPhone, This Mac").unwrap();
    app.submit("label:Search folders").unwrap();
    app.wait_for("text:Where: This Mac [MirrorPhone]").unwrap();
    app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn where_picker_mod_enter_adds_active_device_folder_without_closing() {
    let mut app = bench();

    // Typing "leaf" highlights Leaflet on the active device; Cmd+Enter adds it without closing.
    app.type_text("label:Search folders", "leaf").unwrap();
    app.wait_for("label:Leaflet").unwrap();
    app.press_key("cmd+enter").unwrap();
    app.wait_for("text:Where: ROCKYPC [Icebow, Leaflet]").unwrap();
    app.wait_for("label:Leaflet, chosen").unwrap();
    app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();
    app.wait_for("id:where-selected >> label:Unselect Leaflet").unwrap();
}

#[test]
fn where_picker_mobile_sheet_plus_stays_open_and_row_switches_and_dismisses() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};

    let mut config = EngineConfig::new(Root::of::<PickerBench>());
    config.environment.os = Os::Ios;
    config.viewport = Size { width: px(390.0), height: px(844.0) };
    let mut app = nsh_testing::Headless::start(config).unwrap();

    app.wait_for("id:open-where").unwrap();
    app.press("id:open-where").unwrap();
    app.wait_for("label:Icebow, chosen").unwrap();

    // Tapping `+` adds Leaflet without dismissing the sheet and reveals the Selected strip.
    app.press("label:Also work in Leaflet").unwrap();
    app.wait_for("text:Where: ROCKYPC [Icebow, Leaflet]").unwrap();
    app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();
    app.wait_for("id:done-choosing").unwrap();

    // Tapping a row replaces the selection with only Leaflet and dismisses the sheet.
    app.press("label:Leaflet, chosen").unwrap();
    app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
    app.wait_for_gone("id:done-choosing", std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn where_picker_just_chat_clears_selected_folder_and_closes() {
    let mut app = bench();
    app.wait_for("id:where-just-chat").unwrap();
    app.press("id:where-just-chat").unwrap();
    app.wait_for("text:Where: ROCKYPC []").unwrap();
    app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
}

#[component]
fn AddFolderBench() -> impl IntoElement {
    use crate::ui::settings::projects::Folder;

    let computers = signal(sample_computers());
    let listed = signal(false);
    let listing = signal(None::<Listing>);
    let added_local = signal(0usize);

    let on_choose = move |computer_key: &SharedString| {
        let target = computer_key.clone();
        computers.update(|list| {
            for c in list.iter_mut() {
                c.chosen = c.key == target;
            }
        });
    };
    let on_open_folder = move |path: Option<SharedString>| {
        let next = match path {
            None => Listing {
                at: None,
                up: None,
                folders: vec![Folder {
                    name: "FreshApp".into(),
                    path: "~/Code/FreshApp".into(),
                    repository: true,
                    project: false,
                }],
                unreadable: None,
                not_project: false,
            },
            Some(dir) => Listing { at: Some(dir), up: None, folders: Vec::new(), unreadable: None, not_project: false },
        };
        listing.set(Some(next));
    };
    let on_take_folder = move |path: SharedString| {
        computers.update(|list| {
            for c in list.iter_mut() {
                if c.chosen {
                    for p in c.places.iter_mut() {
                        p.chosen = false;
                    }
                    c.places.push(Place {
                        key: "fresh".into(),
                        name: "FreshApp".into(),
                        path: path.clone(),
                        repository: true,
                        chosen: true,
                    });
                }
            }
        });
    };

    let content = move || {
        let trigger = nsh_base::button().test_id("open-where").child(text(move || {
            computers.with(|list| {
                let active = active_computer(list);
                let device = active.map(|c| c.name.as_str()).unwrap_or("");
                let picked = active
                    .map(|c| {
                        c.places.iter().filter(|p| p.chosen).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                    })
                    .unwrap_or_default();
                SharedString::from(format!("Where: {device} [{picked}] local-adds={}", added_local.get()))
            })
        }));
        let picker = WherePicker {
            computers: move || computers.get(),
            on_choose,
            on_pick: |_: &SharedString, _: &SharedString| {},
            on_toggle: |_: &SharedString, _: &SharedString| {},
            on_chat: || {},
            on_add: move || added_local.update(|n| *n += 1),
            browser: FolderBrowser { listing: move || listing.get(), on_open: on_open_folder, on_take: on_take_folder },
            listed,
            all_devices: None,
            cloud: None,
        };
        view().size_full().p_6().items_start().justify_end().child(picker.build(trigger))
    };
    nsh_core::element::desktop::window().id("main").open(true).content(content)
}

#[test]
fn where_picker_add_folder_closes_after_taking_and_back_returns_to_folders() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};

    // Mobile sheet browsing a remote computer (`This Mac`, `browsed: true`):
    // - Back at browser root returns to the folder list without closing the sheet.
    // - Adding a folder replaces selection with that folder and dismisses the sheet.
    let mut mobile_cfg = EngineConfig::new(Root::of::<AddFolderBench>());
    mobile_cfg.environment.os = Os::Ios;
    mobile_cfg.viewport = Size { width: px(390.0), height: px(844.0) };
    let mut mobile = nsh_testing::Headless::start(mobile_cfg).unwrap();

    mobile.wait_for("id:open-where").unwrap();
    mobile.press("id:open-where").unwrap();
    mobile.press("id:where-device").unwrap();
    mobile.press("label:This Mac").unwrap();
    mobile.wait_for("id:where-add-folder").unwrap();

    mobile.press("id:where-add-folder").unwrap();
    mobile.wait_for("text:FreshApp").unwrap();
    mobile.press("label:Back").unwrap();
    mobile.wait_for("id:where-add-folder").unwrap();
    mobile.wait_for("id:done-choosing").unwrap();

    mobile.press("id:where-add-folder").unwrap();
    mobile.wait_for("text:FreshApp").unwrap();
    mobile.press("text:FreshApp").unwrap();
    mobile.wait_for("text:Add FreshApp").unwrap();
    mobile.press("text:Add FreshApp").unwrap();
    mobile.wait_for("text:Where: This Mac [FreshApp] local-adds=0").unwrap();
    mobile.wait_for_gone("id:done-choosing", std::time::Duration::from_secs(2)).unwrap();

    // Desktop popover on a local computer (`ROCKYPC`, `browsed: false`):
    // clicking Add a folder closes the popover and invokes `on_add`.
    let mut desktop_cfg = EngineConfig::new(Root::of::<AddFolderBench>());
    desktop_cfg.environment.os = Os::MacOs;
    desktop_cfg.viewport = Size { width: px(800.0), height: px(600.0) };
    let mut desktop = nsh_testing::Headless::start(desktop_cfg).unwrap();

    desktop.wait_for("id:open-where").unwrap();
    desktop.press("id:open-where").unwrap();
    desktop.wait_for("id:where-add-folder").unwrap();
    desktop.press("id:where-add-folder").unwrap();
    desktop.wait_for("text:Where: ROCKYPC [Icebow] local-adds=1").unwrap();
    desktop.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
}

#[component]
fn MachineAndChatBench() -> impl IntoElement {
    let computers = signal(vec![
        Computer {
            key: AUTO_MACHINE_KEY.into(),
            name: "Auto \u{00b7} This Mac".into(),
            here: true,
            says: "Best health, load & quota".into(),
            match_note: None,
            chosen: true,
            browsed: false,
            places: vec![],
        },
        Computer {
            key: "mac".into(),
            name: "This Mac".into(),
            here: true,
            says: "".into(),
            match_note: None,
            chosen: false,
            browsed: false,
            places: vec![],
        },
        Computer {
            key: "pc".into(),
            name: "ROCKYPC".into(),
            here: true,
            says: "".into(),
            match_note: None,
            chosen: false,
            browsed: true,
            places: vec![],
        },
    ]);
    let folderless = signal(false);

    let on_choose = move |computer_key: &SharedString| {
        let target = computer_key.clone();
        computers.update(|list| {
            for c in list.iter_mut() {
                c.chosen = c.key == target;
            }
        });
    };

    let content = move || {
        let status = text(move || {
            let active = computers.with(|list| active_computer(list).map(|c| c.name.clone())).unwrap_or_default();
            let mode = if folderless.get() { "No project" } else { "Project" };
            SharedString::from(format!("State: {active} · {mode}"))
        });
        let machine = MachinePicker { computers: move || computers.get(), on_choose }.build();
        let row = just_chat_row(
            || SharedString::from("Full agent \u{00b7} routes to the best computer"),
            move || folderless.get(),
            Some("\u{2318}0".into()),
            move || folderless.set(true),
        );
        view().size_full().p_6().gap_4().justify_end().child(status).child(machine).child(row)
    };
    nsh_core::element::desktop::window().id("main").open(true).content(content)
}

#[test]
fn just_chat_row_stays_single_row_and_machine_picker_switches_between_auto_and_pinned() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};

    let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size { width: px(800.0), height: px(600.0) };
    let mut app = nsh_testing::Headless::start(config).unwrap();

    app.wait_for("text:State: Auto \u{00b7} This Mac · Project").unwrap();
    assert_eq!(app.screen().count("id:just-chat-machine-mac").unwrap(), 0);
    app.press("id:just-chat-row").unwrap();
    app.wait_for("text:State: Auto \u{00b7} This Mac · No project").unwrap();

    app.press("id:machine-chip").unwrap();
    app.wait_for("text:Best health, load & quota").unwrap();
    app.press("label:ROCKYPC").unwrap();
    app.wait_for("text:State: ROCKYPC · No project").unwrap();

    app.press("id:machine-chip").unwrap();
    app.press("label:Auto \u{00b7} This Mac").unwrap();
    app.wait_for("text:State: Auto \u{00b7} This Mac · No project").unwrap();
}

#[test]
fn machine_picker_mobile_sheet_switches_and_dismisses() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};

    let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size { width: px(390.0), height: px(844.0) };
    let mut app = nsh_testing::Headless::start(config).unwrap();

    app.wait_for("id:just-chat-row").unwrap();
    app.press("id:just-chat-row").unwrap();
    app.wait_for("text:State: Auto \u{00b7} This Mac · No project").unwrap();

    app.press("id:machine-chip").unwrap();
    app.wait_for("id:done-machine").unwrap();
    app.press("label:ROCKYPC").unwrap();
    app.wait_for("text:State: ROCKYPC · No project").unwrap();
    app.wait_for_gone("id:done-machine", std::time::Duration::from_secs(2)).unwrap();
}

#[component]
fn PhoneNewSessionScopeBench() -> impl IntoElement {
    use crate::ui::{
        chip::{where_chip, where_chip_group},
        line::{BranchChoice, BranchMenu},
    };

    let long_name = signal(false);
    let body = move || {
        let computers = move || {
            let folder_name: SharedString =
                if long_name.get() { "VeryLongProjectRepositoryName".into() } else { "Icebow".into() };
            vec![
                Computer {
                    key: "mac".into(),
                    name: "RockyMac".into(),
                    here: true,
                    says: "".into(),
                    match_note: Some("Has Icebow".into()),
                    chosen: true,
                    browsed: false,
                    places: vec![Place {
                        key: "p1".into(),
                        name: folder_name,
                        path: "~/Code/Icebow".into(),
                        repository: true,
                        chosen: true,
                    }],
                },
                Computer {
                    key: "pc".into(),
                    name: "ROCKYPC".into(),
                    here: true,
                    says: "".into(),
                    match_note: None,
                    chosen: false,
                    browsed: true,
                    places: vec![],
                },
            ]
        };
        let machine = MachinePicker { computers, on_choose: |_: &SharedString| {} }.build();
        let picker = WherePicker {
            computers,
            listed: signal(false),
            all_devices: None,
            on_choose: |_: &SharedString| {},
            on_pick: |_: &SharedString, _: &SharedString| {},
            on_toggle: |_: &SharedString, _: &SharedString| {},
            on_chat: || {},
            on_add: || {},
            browser: FolderBrowser {
                listing: || None,
                on_open: |_: Option<SharedString>| {},
                on_take: |_: SharedString| {},
            },
            cloud: None,
        };
        let chip = where_chip(
            || None,
            move || vec![if long_name.get() { "VeryLongProjectRepositoryName".into() } else { "Icebow".into() }],
            || None,
        )
        .test_id("where-chip");
        let folder_chip = where_chip_group(picker.build(chip), || true, || {});
        let where_row = view()
            .flex_row()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .items_center()
            .gap(px(4.0))
            .child(machine)
            .child(folder_chip);
        let branch = BranchMenu {
            ways: || {
                vec![BranchChoice {
                    key: "trunk".into(),
                    title: "A new branch from the trunk".into(),
                    about: "In a folder of its own".into(),
                    chosen: true,
                    enabled: true,
                }]
            },
            others: Vec::<BranchChoice>::new,
            on_take: |_: &SharedString| {},
            on_open: || {},
        }
        .build(|| "New from the trunk".into(), || "Branch: a new one from the trunk".into());

        let scope = view()
            .test_id("scope-row")
            .flex_1()
            .flex_row()
            .min_w(px(0.0))
            .overflow_hidden()
            .items_center()
            .gap(px(4.0))
            .child(where_row)
            .child(branch);

        view()
            .size_full()
            .px_4()
            .py_6()
            .gap_3()
            .child(
                nsh_base::button()
                    .test_id("toggle-long-folder")
                    .on_press(move || long_name.update(|v| *v = !*v))
                    .child(text("Toggle long")),
            )
            .child(view().flex_row().items_center().min_w(px(0.0)).px_1().child(scope))
    };
    if is_desktop() {
        nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
    } else {
        body().into_element()
    }
}

#[test]
fn phone_new_session_scope_chips_do_not_overlap_clear_and_branch_icons() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};

    for (os, width) in [(Os::Ios, 390.0), (Os::Ios, 320.0), (Os::MacOs, 340.0)] {
        let mut config = EngineConfig::new(Root::of::<PhoneNewSessionScopeBench>());
        config.environment.os = os;
        config.viewport = Size { width: px(width), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        for step in ["short-folder", "long-folder"] {
            app.wait_for("id:machine-chip").unwrap();
            app.wait_for("id:where-chip").unwrap();
            app.wait_for("label:Switch to No project").unwrap();
            app.wait_for("label:Branch: a new one from the trunk").unwrap();

            let row = app.screen().layout("id:scope-row").unwrap().unwrap().bounds;
            let machine = app.screen().layout("id:machine-chip").unwrap().unwrap().bounds;
            let folder = app.screen().layout("id:where-chip").unwrap().unwrap().bounds;
            let clear = app.screen().layout("label:Switch to No project").unwrap().unwrap().bounds;
            let branch = app.screen().layout("label:Branch: a new one from the trunk").unwrap().unwrap().bounds;

            assert!(
                machine.origin.x.0 + machine.size.width.0 <= folder.origin.x.0 + 0.5,
                "{os:?}@{width} ({step}): machine overlaps folder: machine={machine:?}, folder={folder:?}"
            );
            assert!(
                folder.origin.x.0 + folder.size.width.0 <= clear.origin.x.0 + 0.5,
                "{os:?}@{width} ({step}): folder overlaps clear 'x': folder={folder:?}, clear={clear:?}"
            );
            assert!(
                clear.origin.x.0 + clear.size.width.0 <= branch.origin.x.0 + 0.5,
                "{os:?}@{width} ({step}): clear 'x' overlaps branch chip: clear={clear:?}, branch={branch:?}"
            );
            assert!(
                branch.origin.x.0 + branch.size.width.0 <= row.origin.x.0 + row.size.width.0 + 0.5,
                "{os:?}@{width} ({step}): branch overflows scope row: branch={branch:?}, row={row:?}"
            );

            if step == "short-folder" {
                app.press("id:toggle-long-folder").unwrap();
                app.settle();
            }
        }
    }
}

#[test]
fn computer_subtitle_prefers_project_match_note_when_present() {
    assert_eq!(computer_subtitle("", 3, None).as_str(), "3 folders");
    assert_eq!(computer_subtitle("Offline", 3, None).as_str(), "Offline \u{00B7} 3 folders");
    assert_eq!(computer_subtitle("", 3, Some("Has Icebow")).as_str(), "Has Icebow");
    assert_eq!(computer_subtitle("Offline", 3, Some("Has Icebow")).as_str(), "Offline \u{00B7} Has Icebow");
}

#[test]
fn cloud_remote_search_fires_on_partial_matches_and_deduplicates_queries() {
    use cloud::matches_cloud_repo;

    // 2+ char queries fire even when cached matches exist so older repos outside the warm
    // cache remain discoverable; identical queries are deduplicated.
    assert!(should_schedule_cloud_remote_search("legacy", CloudReposStatus::Ready, false, ""));
    assert!(should_schedule_cloud_remote_search("legacy", CloudReposStatus::Ready, true, ""));
    assert!(!should_schedule_cloud_remote_search("legacy", CloudReposStatus::Ready, true, "legacy"));
    assert!(should_schedule_cloud_remote_search("legacy2", CloudReposStatus::Ready, true, "legacy"));
    // Single-char queries only hit remote when the cache has no matches.
    assert!(!should_schedule_cloud_remote_search("a", CloudReposStatus::Ready, true, ""));
    assert!(should_schedule_cloud_remote_search("z", CloudReposStatus::Ready, false, ""));
    assert!(!should_schedule_cloud_remote_search("legacy", CloudReposStatus::NoCodeHost, false, ""));
    assert!(!should_schedule_cloud_remote_search("", CloudReposStatus::Ready, false, ""));
    let repo = CloudRepo {
        key: "repo:github.com/acme/alpha".into(),
        computer: SharedString::default(),
        kind: icebow_proto::ForgeKind::GitHub,
        host: "github.com".into(),
        full_name: "acme/alpha".into(),
        name: "alpha".into(),
        subtitle: "acme \u{00b7} github.com".into(),
        description: "Payment webhook processor".into(),
        local: false,
        chosen: false,
    };
    assert!(matches_cloud_repo(&repo, "webhook"));
    assert!(!matches_cloud_repo(&repo, "billing"));
}
