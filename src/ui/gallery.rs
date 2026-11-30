use nsh_core::prelude::*;
use tern_proto::{Bytes, Quote, SessionState};

use crate::timeline::{Answer, Block, Entry, Stands, Work};

use super::{
    button::{Size, Variant, button, icon_button, icon_text_button, waiting_icon_button, way_button},
    chip::{ResultKind, agent_chip, place_mark, result_chip, suggestion, where_chip},
    devices::{screen_picture, secret_field},
    icons::Icon,
    layout::{for_form, notice, page, row, section, toast},
    line::{
        Adding, AgentMenu, Along, Choosable, Choosing, Computer, Line, LineField, Offer, Place, Shown, Stop,
        WherePicker, add_menu, along_row, offer_list,
    },
    session::turn::{history, in_background},
    session::{Face, SessionRow, request_card, unfolded},
    settings::{
        Allowance, FolderBrowser, Kept, Pick, Projects, Way, allowances, group_of, kept_field, listed as named_row,
        note, pick, row_button, segmented, setting, swatches, ways,
    },
    status::{Tone, pill, status_glyph},
    text::{Type, heading, label, mono},
    tokens::Brand,
};

#[derive(Clone, PartialEq)]
struct Left {
    kind: ResultKind,
    name: &'static str,
    says: SharedString,
}

#[derive(Clone, PartialEq)]
struct Asked {
    title: SharedString,
    command: SharedString,
    place: SharedString,
}

#[derive(Clone, PartialEq)]
struct SampleWork {
    id: u32,
    title: SharedString,
    projects: SharedString,
    agent: SharedString,
    state: SessionState,
    says: SharedString,
    when: SharedString,
    steps: Vec<SharedString>,
    asked: Option<Asked>,
    left: Vec<Left>,
    open: bool,
}

#[derive(Clone, Copy)]
struct Sample {
    sessions: Signal<Vec<SampleWork>>,
    draft: Signal<String>,
    next_id: Stored<u32>,
}

impl Sample {
    fn new() -> Self {
        let done = |id, title: &'static str, says: &'static str, when: &'static str, left| SampleWork {
            id,
            title: title.into(),
            projects: "storefront".into(),
            agent: "Claude Code".into(),
            state: SessionState::Done,
            says: says.into(),
            when: when.into(),
            steps: Vec::new(),
            asked: None,
            left,
            open: false,
        };
        let sessions = vec![
            SampleWork {
                id: 4,
                title: "Add a cache to the tax lookup".into(),
                projects: "storefront".into(),
                agent: "Claude Code".into(),
                state: SessionState::Waiting,
                says: "Waiting for you. It wants to install a package.".into(),
                when: "Needs you".into(),
                steps: vec![
                    "Reading src/tax/lookup.ts".into(),
                    "Writing a small cache with a five-minute expiry".into(),
                ],
                asked: Some(Asked {
                    title: "Install a package?".into(),
                    command: "npm install lru-cache@11.0.2".into(),
                    place: "In storefront. Uses the network and changes package.json.".into(),
                }),
                left: Vec::new(),
                open: true,
            },
            SampleWork {
                id: 3,
                title: "Rename postcode to postalCode in the API and both apps".into(),
                projects: "storefront · storefront-web · storefront-ios".into(),
                agent: "Codex".into(),
                state: SessionState::Running,
                says: "storefront-web: updating the API types and the address form".into(),
                when: "Working".into(),
                steps: vec![
                    "Finding every use of postcode in the three projects".into(),
                    "storefront: renaming the field and accepting the old name for one release".into(),
                    "storefront-web: updating the API types and the address form".into(),
                ],
                asked: None,
                left: Vec::new(),
                open: true,
            },
            done(
                2,
                "Draft the release notes for 3.8",
                "Drafted from 31 merged pull requests. Three items need your wording.",
                "2 h ago",
                vec![Left { kind: ResultKind::File, name: "File", says: "RELEASE-3.8.md".into() }],
            ),
            done(
                1,
                "Find the flaky test in checkout",
                "It was a timer in cart.spec.ts. Fixed, then ran it 50 times without a failure.",
                "Yesterday",
                vec![Left { kind: ResultKind::Changes, name: "Changes", says: "1 file".into() }],
            ),
        ];
        Self { sessions: signal(sessions), draft: signal(String::new()), next_id: stored(5) }
    }

    fn change(&self, id: u32, change: impl FnOnce(&mut SampleWork)) {
        self.sessions.update(|sessions| {
            if let Some(session) = sessions.iter_mut().find(|session| session.id == id) {
                change(session);
            }
        });
    }

    fn toggle(&self, id: u32) {
        self.change(id, |session| session.open = !session.open);
    }

    fn answer(&self, id: u32, allowed: bool) {
        self.change(id, |session| {
            session.asked = None;
            if allowed {
                session.state = SessionState::Running;
                session.when = "Working".into();
                session.says = "Allowed once. Installing lru-cache".into();
                session.steps.push("Installing lru-cache".into());
            } else {
                session.state = SessionState::Stopped;
                session.when = "Just now".into();
                session.says = "Stopped. You said no to installing lru-cache.".into();
            }
        });
    }

    fn working(&self) -> Option<u32> {
        let working = |session: &SampleWork| session.open && session.state == SessionState::Running;
        self.sessions.with(|sessions| sessions.iter().find(|session| working(session)).map(|session| session.id))
    }

    fn stop(&self, id: u32) {
        self.change(id, |session| {
            session.asked = None;
            session.state = SessionState::Stopped;
            session.when = "Just now".into();
            session.says = "Stopped by you.".into();
        });
    }

    fn send(&self, text: String) {
        let id = self.next_id.with(|next| {
            *next += 1;
            *next - 1
        });
        self.sessions.update(|sessions| {
            sessions.insert(
                0,
                SampleWork {
                    id,
                    title: text.into(),
                    projects: "storefront".into(),
                    agent: "Claude Code".into(),
                    state: SessionState::Running,
                    says: "Starting".into(),
                    when: "Working".into(),
                    steps: vec!["Starting".into()],
                    asked: None,
                    left: Vec::new(),
                    open: true,
                },
            );
        });
    }
}

fn buttons() -> impl IntoElement {
    view()
        .gap_3()
        .child(row([
            button(Variant::Primary, Size::Md, "Keep"),
            button(Variant::Default, Size::Md, "Share"),
            button(Variant::Danger, Size::Md, "Let go"),
            button(Variant::Default, Size::Md, "Disabled").disabled(true),
        ]))
        .child(row([
            icon_text_button(Variant::Default, Size::Sm, Icon::Terminal, "Terminal"),
            icon_text_button(Variant::Default, Size::Sm, Icon::Stop, "Stop"),
            icon_text_button(Variant::Default, Size::Sm, Icon::Folder, "Projects"),
        ]))
        .child(row([
            icon_button(Icon::Terminal, "Terminal"),
            icon_button(Icon::Folder, "Projects"),
            icon_button(Icon::Branch, "Repository"),
        ]))
        .child(row([
            way_button(Icon::ChevronLeft, "Back", || true),
            way_button(Icon::ChevronRight, "Forward", || false),
        ]))
        .child(row([
            waiting_icon_button(Icon::Screen, || "Screen".into(), || false),
            waiting_icon_button(Icon::Screen, || "Screen: its system is asking".into(), || true),
        ]))
}

fn marks() -> impl IntoElement {
    let named = |state: SessionState, name: &'static str| {
        view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .pr_3()
            .child(status_glyph(move || state))
            .child(label(name, Type::Step))
    };
    view()
        .gap_3()
        .child(row([
            named(SessionState::Running, "Running"),
            named(SessionState::Waiting, "Waiting"),
            named(SessionState::Done, "Done"),
            named(SessionState::Stopped, "Stopped"),
        ]))
        .child(row([pill("Running", Tone::Live), pill("Gone quiet", Tone::Attention), pill("Finished", Tone::Neutral)]))
}

fn where_to_work() -> impl IntoElement {
    fn place(key: &str, name: &str, path: &str, chosen: bool) -> Place {
        Place {
            key: key.to_owned().into(),
            name: name.to_owned().into(),
            path: path.to_owned().into(),
            repository: true,
            chosen,
        }
    }
    let computers = || {
        vec![
            Computer {
                key: "mac".into(),
                name: "This computer".into(),
                here: true,
                says: SharedString::default(),
                chosen: true,
                browsed: false,
                places: vec![
                    place("p1", "storefront", "/Users/ada/code/storefront", true),
                    place("p2", "storefront-web", "/Users/ada/code/storefront-web", false),
                ],
            },
            Computer {
                key: "pc".into(),
                name: "The studio PC".into(),
                here: false,
                says: "Out of reach".into(),
                chosen: false,
                browsed: true,
                places: vec![place("p1", "windows-build", "C:\\Users\\ada\\windows-build", false)],
            },
        ]
    };
    let picker = WherePicker {
        computers,
        on_choose: |_: &SharedString| {},
        on_toggle: |_: &SharedString, _: &SharedString| {},
        on_add: || {},
        browser: FolderBrowser {
            listing: || None,
            on_open: |_: Option<SharedString>| {},
            on_take: |_: SharedString| {},
        },
    };
    let chip = where_chip(|| Some("This computer".into()), || vec!["storefront".into()], || Some("main".into()));
    row([picker.build(chip).into_element()])
}

fn notices() -> impl IntoElement {
    view()
        .gap_3()
        .child(view().h(px(210.0)).child(notice(
            "Tern\u{2019}s host did not start",
            "It was started, and has not answered.",
            button(Variant::Primary, Size::Md, "Try again"),
        )))
        .child(toast("That session is not running."))
}

fn screen() -> impl IntoElement {
    let pressed = signal(SharedString::from("Press the screen."));
    let sent = signal(false);
    let desktop = "<svg xmlns='http://www.w3.org/2000/svg' width='1600' height='1000'>\
                   <rect width='1600' height='1000' fill='#2f3b52'/>\
                   <rect x='560' y='330' width='480' height='300' rx='24' fill='#3a3a3c'/></svg>";
    let source = signal(SharedString::from(format!("data:image/svg+xml;base64,{}", Bytes(desktop.into()).base64())));
    let picture = screen_picture(
        move || source.get(),
        move |x, y| pressed.set(format!("Pressed at {x:.2} across and {y:.2} down.").into()),
    );
    view()
        .gap_2()
        .child(view().h(px(220.0)).child(picture))
        .child(note(move || pressed.get()))
        .child(secret_field("Type on the computer", "Its password, then Return", move |_| sent.set(true)))
        .child(note(move || SharedString::from(if sent.get() { "Sent, and cleared." } else { "" })))
}

fn choices() -> impl IntoElement {
    let look = signal("system");
    let looks = vec![("system", Icon::Contrast, "System"), ("light", Icon::Sun, "Light"), ("dark", Icon::Moon, "Dark")];
    let agent = signal(SharedString::from("auto"));
    let agents = || {
        let way = |key: &str, name: &str, about: &str, says: &str, open: bool, act: &str| Way {
            key: key.to_owned().into(),
            glyph: (key != "auto").then(|| Icon::of_agent(name)),
            name: name.to_owned().into(),
            about: about.to_owned().into(),
            says: says.to_owned().into(),
            open,
            act: act.to_owned().into(),
        };
        vec![
            way("auto", "Choose for me", "The first agent found on the computer.", "Claude Code", true, ""),
            way(
                "claude",
                "Claude Code",
                "Tern\u{2019}s own copy, 0.113.0. 0.114.0 is out.",
                "Installed",
                true,
                "Update",
            ),
            way("codex", "Codex", "", "Not installed", false, "Install"),
        ]
    };
    let name = signal(SharedString::from("The studio Mac"));
    view()
        .child(setting(
            "Light or dark",
            "System follows this device.",
            segmented("Theme", looks, move || look.get(), move |chosen| look.set(chosen)),
        ))
        .child(group_of(
            "Which agent",
            ways("Agent", agents, move || agent.get(), move |chosen: &SharedString| agent.set(chosen.clone()), |_| {}),
        ))
        .child(group_of(
            "Name",
            view().gap_2().child(note("What this computer is called on your other devices.")).child(kept_field(
                "Computer name",
                move || name.get(),
                "This computer\u{2019}s name",
                false,
                move |kept| {
                    name.set(kept.into());
                },
            )),
        ))
        .child(group_of(
            "Computers",
            named_row(Icon::Computer, "The studio PC", "Here now", || true, row_button("Remove")),
        ))
        .child(group_of("The studio PC", {
            let kept = |key: &str, name: &str, path: &str| Kept {
                key: key.to_owned().into(),
                name: name.to_owned().into(),
                path: path.to_owned().into(),
            };
            Projects {
                projects: move || {
                    vec![
                        kept("p1", "windows-build", "C:\\Users\\ada\\windows-build"),
                        kept("p2", "storefront", "C:\\Users\\ada\\storefront"),
                    ]
                },
                here: || true,
                browsed: true,
                on_remove: |_: &SharedString| {},
                on_add: || {},
                browser: FolderBrowser {
                    listing: || None,
                    on_open: |_: Option<SharedString>| {},
                    on_take: |_: SharedString| {},
                },
            }
            .rows()
        }))
        .child(group_of("What agents may do", {
            let allowed = signal(false);
            let rows = move || {
                let one = |key: &str, name: &str, about: &str, allowed: Option<bool>, how: &str, act: &str| Allowance {
                    key: key.to_owned().into(),
                    name: name.to_owned().into(),
                    about: about.to_owned().into(),
                    allowed,
                    how: how.to_owned().into(),
                    act: act.to_owned().into(),
                };
                let screen = if allowed.get() { (Some(true), "") } else { (Some(false), "Allow\u{2026}") };
                vec![
                    one("accessibility", "Accessibility", "Use the mouse and keyboard.", Some(true), "", ""),
                    one(
                        "screen",
                        "Screen Recording",
                        "See the screen: take screenshots and recordings of it.",
                        screen.0,
                        "In System Settings, Privacy & Security, Screen Recording, turn on ternd.",
                        screen.1,
                    ),
                    one("files", "Full Disk Access", "Open every folder.", None, "", ""),
                ]
            };
            allowances("Permissions", rows, move |_: &SharedString| allowed.set(true))
        }))
        .child(group_of("The agent\u{2019}s own settings", {
            let model = signal(SharedString::from("sonnet"));
            let models = || {
                let one = |key: &'static str, name: &'static str, about: &'static str| Pick {
                    key: key.into(),
                    name: name.into(),
                    about: about.into(),
                };
                vec![
                    one("opus", "Opus", "Most capable, for hard work"),
                    one("sonnet", "Sonnet", "Fast, for everyday work"),
                ]
            };
            let choose =
                pick(|| "Model".into(), models, move || model.get(), move |key: &SharedString| model.set(key.clone()));
            setting("Model", "Which model answers", choose)
        }))
        .child(group_of("Icon", {
            let icon = signal("ink");
            let icons = vec![
                ("ink", "Ink", (Brand::Ink, Brand::Paper, Brand::Live)),
                ("sea", "Sea", (Brand::Sea, Brand::Paper, Brand::Sun)),
                ("sun", "Sun", (Brand::Sun, Brand::Ink, Brand::Sea)),
                ("night", "Night", (Brand::Ink, Brand::Paper, Brand::Sun)),
            ];
            swatches("App icon", icons, move || icon.get(), move |chosen| icon.set(chosen))
        }))
}

fn chips() -> impl IntoElement {
    let branch = |branch: Option<&'static str>| move || branch.map(SharedString::from);
    let chosen = |names: &'static [&'static str], on: Option<&'static str>| {
        where_chip(|| None, move || names.iter().map(|name| SharedString::from(*name)).collect(), branch(on))
    };
    let said = |names: &'static [&'static str], on: Option<&'static str>| {
        place_mark(|| None, move || names.iter().map(|name| SharedString::from(*name)).collect(), branch(on))
    };
    let several = &["storefront", "storefront-web", "storefront-ios"];
    let elsewhere = || Some(SharedString::from("The studio PC"));
    view()
        .gap_3()
        .child(row([chosen(&[], None), chosen(&["notes"], None), chosen(&["storefront"], Some("main"))]))
        .child(row([chosen(several, Some("checkout-redesign"))]))
        .child(row([
            where_chip(elsewhere, || vec!["windows-build".into()], branch(Some("main"))).into_element(),
            place_mark(elsewhere, || vec!["windows-build".into()], branch(Some("main"))).into_element(),
        ]))
        .child(row([said(&[], None), said(&["storefront"], Some("main")), said(several, Some("tern/w12"))]))
        .child(row([
            agent_chip(|| "Claude Code".into(), || "Default (recommended)".into()),
            agent_chip(|| "Codex".into(), SharedString::default),
            agent_chip(|| "node agent.js".into(), SharedString::default),
        ]))
        .child(along_row(
            || {
                const CHART: &[u8] = include_bytes!("../../tests/fixtures/tide-chart.png");
                let chart = nsh_core::platform::clipboard::data_uri("image/png", CHART);
                let thing = |key: &'static str, name: &'static str, under: &'static str, shown: Shown| Along {
                    key: key.into(),
                    name: name.into(),
                    under: under.into(),
                    shown,
                };
                vec![
                    thing("picture", "Pasted image.png", "PNG \u{00b7} 6.0 KB", Shown::Picture(chart.into())),
                    thing("file", "tide notes for the harbour master.txt", "TXT \u{00b7} 1.2 KB", Shown::File),
                    thing("folder", "photos", "Folder", Shown::Folder),
                    thing(
                        "session",
                        "Rename postcode to postalCode in the API and both apps",
                        "Session",
                        Shown::Session,
                    ),
                    thing(
                        "unread",
                        "screenshot 2026-11-29 at 09.41.png",
                        "PNG \u{00b7} 312 KB",
                        Shown::Picture("/no/such/picture.png".into()),
                    ),
                ]
            },
            |_| {},
            |_| {},
        ))
        .child(row([false, true].map(|own| {
            let all = move || {
                let one = |key: &'static str, name: &'static str, about: &'static str| Pick {
                    key: key.into(),
                    name: name.into(),
                    about: about.into(),
                };
                vec![Choosable {
                    key: "mode".into(),
                    name: "Mode".into(),
                    says: if own { "Plan only" } else { "Ask first" }.into(),
                    own,
                    choices: vec![
                        one("ask", "Ask first", "Asks before it changes anything"),
                        one("plan", "Plan only", "Changes nothing"),
                    ],
                    chosen: if own { "plan" } else { "ask" }.into(),
                }]
            };
            AgentMenu {
                takers: Vec::new,
                on_take: |_: &SharedString| {},
                title: || "For this session".into(),
                options: all,
                on_open: || {},
                on_choose: |_: &SharedString, _: &SharedString| {},
            }
            .build(agent_chip(|| "Claude Code".into(), || "Opus".into()))
            .into_element()
        })))
        .child(view().max_w(px(420.0)).child(history(
            || vec![sample_work(Stands::Done), sample_answer(), sample_work(Stands::Live)],
            |_| {},
            |_, _| {},
            |_| {},
            |_| {},
        )))
        .child(
            view()
                .max_w(px(420.0))
                .child(in_background(|| Some(("Running in the background \u{00b7} Build the app".into(), 1)), || {})),
        )
        .child(view().max_w(px(420.0)).child(offer_list(
            "Point at",
            || {
                let offer = |key: &'static str, title: &'static str, under: &'static str| Offer {
                    key: key.into(),
                    glyph: Icon::At,
                    title: title.into(),
                    under: under.into(),
                };
                vec![
                    offer("w2", "Build the Windows version and hand it over", "Just now"),
                    offer("w1", "Draft the release notes for 3.8", "2 h ago"),
                ]
            },
            Choosing { at: || 0, by: |_| {} },
            |_| {},
        )))
        .child(row([
            result_chip(ResultKind::Changes, "Changes", || "5 files".into()),
            result_chip(ResultKind::Ci(tern_proto::CiState::Running), "CI", || "Running".into()),
            result_chip(ResultKind::Ci(tern_proto::CiState::Failed), "CI", || "Failed".into()),
            result_chip(ResultKind::File, "File", || "receipts-2026-10.csv".into()),
            result_chip(ResultKind::Page { left: 0.7, kept: false }, "Page", || "Checkout latency · 42 min".into()),
            result_chip(ResultKind::Page { left: 0.05, kept: false }, "Page", || "Tax table · 3 min".into()),
            result_chip(ResultKind::Page { left: 1.0, kept: true }, "Page", || "Release checklist · kept".into()),
        ]))
        .child(suggestion("Show my open pull requests across all projects at the top."))
        .child(mono("~/Code/storefront", Type::Meta))
}

fn sample_work(stands: Stands) -> Block {
    let step = |text: &'static str, times| Entry::Step { text: text.into(), times };
    let entries = vec![
        Entry::Note(
            "The suite passes alone and fails in a batch, so I\u{2019}ll look for **shared state** first.".into(),
        ),
        step("Read cart.spec.ts", 3),
        step("Run the cart suite 50 times", 1),
    ];
    Block::Work(Work { entries, from_ms: 1_000, to_ms: 193_000, stands })
}

fn sample_answer() -> Block {
    Block::Answer(Answer::from(
        "The flake comes from the cache the suites share:\n\n```mermaid\nflowchart TD\n    Suite[Cart suite] --> Cache[(Shared cache)]\n    Other[Tax suite] --> Cache\n    Cache --> Stale{Cleared between runs?}\n    Stale -->|no| Fails([Fails in a batch])\n    Stale -.->|yes| Passes([Passes])\n```",
    ))
}

fn face(session: ReadSignal<SampleWork>) -> impl Fn() -> Face + Copy {
    move || {
        session.with(|session| Face {
            state: session.state,
            folders: session.projects.split(" \u{00b7} ").map(|name| SharedString::from(name.to_owned())).collect(),
            title: session.title.clone(),
            place: session.projects.clone(),
            agent: session.agent.clone(),
            says: session.says.clone(),
            when: session.when.clone(),
            settles: false,
        })
    }
}

fn listed(sample: Sample, session: ReadSignal<SampleWork>) -> impl IntoElement {
    let id = session.get_untracked().id;
    SessionRow(face(session)).listed(move || session.with(|session| session.open), move || sample.toggle(id), || {})
}

fn opened(sample: Sample, session: ReadSignal<SampleWork>) -> impl IntoElement {
    let id = session.get_untracked().id;
    let state = move || session.with(|session| session.state);
    let request = when(
        move || session.with(|session| session.asked.is_some()),
        move || {
            let asked = move |part: fn(&Asked) -> SharedString| {
                move || session.with(|session| session.asked.as_ref().map(part).unwrap_or_default())
            };
            request_card(
                asked(|asked| asked.title.clone()),
                asked(|asked| asked.command.clone()),
                asked(|asked| asked.place.clone()),
                [
                    button(Variant::Primary, Size::Md, "Allow once").on_press(move || sample.answer(id, true)),
                    button(Variant::Default, Size::Md, "Always allow").on_press(move || sample.answer(id, true)),
                    button(Variant::Danger, Size::Md, "Deny").on_press(move || sample.answer(id, false)),
                ],
                vec!["Always allow: commands that start with npm install, in storefront".into()],
            )
        },
    );
    let left = each(
        move || session.with(|session| session.left.clone()),
        |left: &Left| left.says.clone(),
        |left, _| {
            let left = stored(left.get_untracked());
            result_chip(left.with(|left| left.kind), left.with(|left| left.name), move || {
                left.with(|left| left.says.clone())
            })
        },
    );
    let blocks = move || {
        let steps = session.with(|session| session.steps.clone());
        let entries = steps.iter().map(|text| Entry::Step { text: text.clone(), times: 1 }).collect();
        let stands = match state() {
            SessionState::Running => Stands::Live,
            SessionState::Stopped => Stands::Stopped,
            _ => Stands::Done,
        };
        vec![Block::Work(Work { entries, from_ms: 0, to_ms: 0, stands })]
    };
    unfolded(
        view()
            .gap_3()
            .child(view().flex_row().flex_wrap().gap_2().child(left))
            .child(history(blocks, |_| {}, |_, _| {}, |_| {}, |_| {}))
            .child(request),
    )
}

fn content(sample: Sample) -> impl IntoElement {
    let said = signal(SharedString::default());
    view()
        .gap_8()
        .child(
            view()
                .gap_1()
                .child(heading("Tern"))
                .child(label("The design system. Every control, in every variant and state.", Type::Body)),
        )
        .child(section("Buttons", buttons()))
        .child(section("Marks", marks()))
        .child(section("Chips", chips()))
        .child(section("Where to work", where_to_work()))
        .child(section("Notices", notices()))
        .child(section("Settings", choices()))
        .child(section("Another computer\u{2019}s screen", screen()))
        .child(section(
            "Sessions",
            view().gap_1().child(each(
                sample.sessions,
                |session: &SampleWork| session.id,
                move |row, _| listed(sample, row),
            )),
        ))
        .child(section(
            "The open session",
            view().gap_6().child(each(
                move || sample.sessions.get().into_iter().filter(|session| session.open).collect::<Vec<_>>(),
                |session: &SampleWork| session.id,
                move |row, _| opened(sample, row),
            )),
        ))
        .child(section(
            "The Line",
            view()
                .gap_2()
                .child(
                    Line {
                        draft: sample.draft,
                        quotes: signal(Vec::new()),
                        predicts: || None,
                        asks: || "Say what you want…",
                        field: LineField::default(),
                        ready: || true,
                        on_send: move |text: String| sample.send(text),
                        on_talk: Some(Box::new(move || said.set("You asked to talk.".into()))),
                        stop: None,
                        over: None,
                        on_files: None,
                        on_choose_files: Some(Box::new(move || said.set("You asked to attach files.".into()))),
                        takes_return: None,
                    }
                    .build(
                        Some(add_menu(
                            || vec![Adding::Photos, Adding::Files, Adding::Folder],
                            move |way| {
                                let what = match way {
                                    Adding::Photos => "photos",
                                    Adding::Files => "files",
                                    Adding::Folder => "a folder",
                                };
                                said.set(format!("You asked to attach {what}.").into());
                            },
                        )),
                        Some(
                            where_chip(|| None, || vec![SharedString::from("storefront")], || Some("main".into()))
                                .on_press(move || said.set("You asked where to work.".into())),
                        ),
                        None::<View>,
                    ),
                )
                .child(label(said, Type::Meta))
                .child(
                    Line {
                        draft: signal(String::new()),
                        quotes: signal(vec![
                            Quote::from("went from about 310 ms to 1.9 s at 02:14"),
                            Quote {
                                words: "the cache was cold after the deploy".to_owned(),
                                reply: "Warm it before the switch".to_owned(),
                            },
                        ]),
                        predicts: || None,
                        asks: || "Ask about this…",
                        field: LineField::default(),
                        ready: || true,
                        on_send: |_: String| {},
                        on_talk: None,
                        stop: None,
                        over: None,
                        on_files: None,
                        on_choose_files: None,
                        takes_return: None,
                    }
                    .build(None::<View>, None::<View>, None::<View>),
                )
                .child(
                    Line {
                        draft: signal(String::new()),
                        quotes: signal(Vec::new()),
                        predicts: || Some("Add Thursday's times to the README".into()),
                        asks: || "Say more…",
                        field: LineField::default(),
                        ready: || true,
                        on_send: |_: String| {},
                        on_talk: None,
                        stop: None,
                        over: None,
                        on_files: None,
                        on_choose_files: None,
                        takes_return: None,
                    }
                    .build(None::<View>, None::<View>, None::<View>),
                )
                .child(
                    Line {
                        draft: signal(String::new()),
                        quotes: signal(Vec::new()),
                        predicts: || None,
                        asks: || "Say what to do next\u{2026}",
                        field: LineField::default(),
                        ready: || true,
                        on_send: |_: String| {},
                        on_talk: None,
                        stop: Some(Stop {
                            going: Box::new(move || sample.working().is_some()),
                            on_stop: Box::new(move || {
                                if let Some(id) = sample.working() {
                                    sample.stop(id);
                                }
                            }),
                        }),
                        over: None,
                        on_files: None,
                        on_choose_files: None,
                        takes_return: None,
                    }
                    .build(None::<View>, None::<View>, None::<View>),
                ),
        ))
}

pub fn gallery() -> impl IntoElement {
    let sample = Sample::new();
    for_form(move || page(content(sample)))
}
