//! The design system's own page: every control of this layer, in every variant and state, on
//! sample data. New controls are reviewed here before a screen uses them. It is part of the
//! layer, not a screen of the app: it is the one place that needs every control by name, so
//! screens are shown only what a screen is built from. Nothing here reaches a host.

use nsh_core::prelude::*;
use tern_proto::SessionState;

use super::{
    button::{Size, Variant, button, icon_button, icon_text_button, tile_row, way_button},
    chip::{ResultKind, agent_chip, place_mark, result_chip, suggestion, where_chip},
    devices::{Computer, ComputerPicker},
    icons::Icon,
    layout::{for_form, notice, page, row, section, toast},
    line::{Along, Choosable, Line, Offer, SESSIONS_OFFERED, along_row, offer_list, options_menu},
    session::{SessionRow, Step, request_card, step_list},
    settings::{
        Allowance, Pick, Way, allowances, group_of, kept_field, listed as named_row, note, pick, row_button, segmented,
        setting, swatches, ways,
    },
    status::{Reach, Tone, host_mark, pill, status_glyph},
    text::{Type, heading, label, mono},
    tokens::Brand,
};

/// What a sample session left behind.
#[derive(Clone, PartialEq)]
struct Left {
    kind: ResultKind,
    /// What kind it is, in a word, and what its button says.
    name: &'static str,
    says: SharedString,
}

/// A request a sample session raised: what would run, and where.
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

/// The sample sessions and what is typed in the Line. `Copy`, made once by the screen.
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

    /// The person answered a session's request.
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

    fn stop(&self, id: u32) {
        self.change(id, |session| {
            session.asked = None;
            session.state = SessionState::Stopped;
            session.when = "Just now".into();
            session.says = "Stopped by you.".into();
        });
    }

    /// The person sent what was in the Line: a new session starts at the top.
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
            button(Variant::Primary, Size::Lg, "Allow once"),
            button(Variant::Default, Size::Lg, "Always allow npm install"),
            button(Variant::Danger, Size::Lg, "Deny"),
        ]))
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
        // The bar's back and forward: back has somewhere to go, forward has not.
        .child(row([
            way_button(Icon::ChevronLeft, "Back", || true),
            way_button(Icon::ChevronRight, "Forward", || false),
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
        .child(row([
            host_mark("This computer", || Reach::Here, "").pr_3(),
            host_mark("Studio Mac", || Reach::Away, "Disconnected"),
        ]))
        // The computer the Line speaks to, in the bar, and the list it opens.
        .child(row([ComputerPicker {
            computers: || {
                let computer = |key: &str, name: &str, here: bool, says: &str, chosen: bool| Computer {
                    key: key.to_owned().into(),
                    name: name.to_owned().into(),
                    here,
                    says: says.to_owned().into(),
                    chosen,
                };
                vec![
                    computer("mac", "Studio Mac", true, "This computer", true),
                    computer("pc", "The studio PC", false, "Out of reach", false),
                ]
            },
            on_choose: |_: &SharedString| {},
        }
        .build(
            signal(false),
            || tile_row(Icon::Plus, "Add a computer\u{2026}", None::<View>, view()),
            None::<fn() -> View>,
        )
        .into_element()]))
}

fn notices() -> impl IntoElement {
    view()
        .gap_3()
        // A notice fills the middle of a screen; here it gets a box to fill.
        .child(view().h(px(210.0)).child(notice(
            "Tern\u{2019}s host did not start",
            "It was started, and has not answered.",
            button(Variant::Primary, Size::Md, "Try again"),
        )))
        .child(toast("That session is not running."))
}

/// What Settings is made of: a way among a few, a way among several with a sentence each, a
/// line of text that is kept, a row that names something there is one of, and an icon among a
/// few.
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
        // What a computer's system allows: one allowed, one to ask for, one only read.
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
        // One thing among a list too long to lay out: the agent's own model.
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
        // One icon among a few, each as it looks.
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
    let chosen = |names: &'static [&'static str]| {
        where_chip(move || names.iter().map(|name| SharedString::from(*name)).collect())
    };
    let said = |names: &'static [&'static str]| {
        place_mark(move || names.iter().map(|name| SharedString::from(*name)).collect())
    };
    view()
        .gap_3()
        .child(row([chosen(&[]), chosen(&["storefront"]), chosen(&["storefront", "storefront-web", "storefront-ios"])]))
        .child(row([said(&[]), said(&["storefront"]), said(&["storefront", "storefront-web", "storefront-ios"])]))
        // Which agent: its maker's logo, or the glyph of any agent for one Tern does not know.
        .child(row([
            agent_chip(|| "Claude Code".into()),
            agent_chip(|| "Codex".into()),
            agent_chip(|| "node agent.js".into()),
        ]))
        // What goes with what is said: a file attached and a session pointed at, and the sessions
        // an "@" offers.
        .child(along_row(
            || {
                let thing = |key: &'static str, name: &'static str, session: bool| Along {
                    key: key.into(),
                    name: name.into(),
                    session,
                };
                vec![
                    thing("file", "screenshot 2026-11-29 at 09.41.png", false),
                    thing("session", "Rename postcode to postalCode in the API and both apps", true),
                ]
            },
            |_| {},
        ))
        // The agent's own settings for one session: the button, plain and with a choice made.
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
                        one("", "As in Settings", "Left to the agent"),
                        one("ask", "Ask first", "Asks before it changes anything"),
                        one("plan", "Plan only", "Changes nothing"),
                    ],
                    chosen: if own { "plan" } else { "" }.into(),
                }]
            };
            options_menu(|| "For this session".into(), all, || {}, |_, _| {}).into_element()
        })))
        // What an agent said on its way stands among what it did, in its own words.
        .child(view().max_w(px(420.0)).child(step_list(
            || {
                let line = |text: &'static str, said: bool| Step { text: text.into(), said };
                vec![
                    line(
                        "The suite passes alone and fails in a batch, so I\u{2019}ll look for **shared state** first.",
                        true,
                    ),
                    line("Read cart.spec.ts", false),
                    line("Run the cart suite 50 times", false),
                ]
            },
            || false,
        )))
        .child(view().max_w(px(420.0)).child(offer_list(
            SESSIONS_OFFERED,
            || {
                let offer = |key: &'static str, title: &'static str, under: &'static str| Offer {
                    key: key.into(),
                    title: title.into(),
                    under: under.into(),
                };
                vec![
                    offer("w2", "Build the Windows version and hand it over", "Just now"),
                    offer("w1", "Draft the release notes for 3.8", "2 h ago"),
                ]
            },
            |_| {},
        )))
        .child(row([
            result_chip(ResultKind::Changes, "Changes", || "5 files".into()),
            result_chip(ResultKind::File, "File", || "receipts-2026-10.csv".into()),
            result_chip(ResultKind::Page { left: 0.7, kept: false }, "Page", || "Checkout latency · 42 min".into()),
            result_chip(ResultKind::Page { left: 0.05, kept: false }, "Page", || "Tax table · 3 min".into()),
            result_chip(ResultKind::Page { left: 1.0, kept: true }, "Page", || "Release checklist · kept".into()),
        ]))
        .child(suggestion("Show my open pull requests across all projects at the top."))
        .child(mono("~/Code/storefront", Type::Meta))
}

/// What a sample session shows wherever it is drawn.
fn face(
    session: ReadSignal<SampleWork>,
) -> SessionRow<
    impl Fn() -> SessionState + Copy + 'static,
    impl IntoReactive<SharedString>,
    impl Fn() -> SharedString + Copy + 'static,
    impl Fn() -> SharedString + Copy + 'static,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
> {
    SessionRow {
        state: move || session.with(|session| session.state),
        title: move || session.with(|session| session.title.clone()),
        projects: move || session.with(|session| session.projects.clone()),
        agent: move || session.with(|session| session.agent.clone()),
        says: move || session.with(|session| session.says.clone()),
        when: move || session.with(|session| session.when.clone()),
    }
}

/// One sample session as its row in a list. Pressing it shows it as the open session below, or
/// takes it from there.
fn listed(sample: Sample, session: ReadSignal<SampleWork>) -> impl IntoElement {
    let id = session.get_untracked().id;
    face(session).listed(move || session.with(|session| session.open), move || sample.toggle(id))
}

/// One sample session as the open one.
fn opened(sample: Sample, session: ReadSignal<SampleWork>) -> impl IntoElement {
    let id = session.get_untracked().id;
    let state = move || session.with(|session| session.state);
    let running = move || state() == SessionState::Running;
    let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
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
                    button(Variant::Primary, Size::Lg, "Allow once").on_press(move || sample.answer(id, true)),
                    button(Variant::Default, Size::Lg, "Always allow").on_press(move || sample.answer(id, true)),
                    button(Variant::Danger, Size::Lg, "Deny").on_press(move || sample.answer(id, false)),
                ],
                vec!["Always allow: commands that start with npm install, in storefront".into()],
            )
        },
    );
    let tools = when(live, move || {
        row([
            icon_text_button(Variant::Default, Size::Sm, Icon::Terminal, "Terminal"),
            icon_text_button(Variant::Default, Size::Sm, Icon::Stop, "Stop").on_press(move || sample.stop(id)),
        ])
    });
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
    face(session).opened(
        || false,
        left,
        view()
            .gap_3()
            .child(request)
            .child(step_list(
                move || {
                    session
                        .with(|session| session.steps.iter().cloned().map(|text| Step { text, said: false }).collect())
                },
                running,
            ))
            .child(tools),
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
        .child(section("Notices", notices()))
        .child(section("Settings", choices()))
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
                        quote: signal(None),
                        predicts: || None,
                        asks: || "Say what you want…",
                        field: element_ref(),
                        ready: || true,
                        on_send: move |text: String| sample.send(text),
                        on_talk: Some(Box::new(move || said.set("You asked to talk.".into()))),
                        stop: None,
                        over: None,
                        on_drop: None,
                        takes_return: None,
                    }
                    .build(
                        Some(
                            where_chip(|| vec![SharedString::from("storefront")])
                                .on_press(move || said.set("You asked where to work.".into())),
                        ),
                        Some(
                            icon_button(Icon::Terminal, "Terminal")
                                .on_press(move || said.set("You asked for the terminal.".into())),
                        ),
                    ),
                )
                .child(label(said, Type::Meta))
                // With nothing to put under what is typed, the Line is one row.
                .child(
                    Line {
                        draft: signal(String::new()),
                        // What a session showed, that the next thing said is about.
                        quote: signal(Some("went from about 310 ms to 1.9 s at 02:14".to_owned())),
                        predicts: || None,
                        asks: || "Ask about this…",
                        field: element_ref(),
                        ready: || true,
                        on_send: |_: String| {},
                        on_talk: None,
                        stop: None,
                        over: None,
                        on_drop: None,
                        takes_return: None,
                    }
                    .build(None::<View>, None::<View>),
                )
                // What Tern predicts will be said next, as ghost text that Tab takes.
                .child(
                    Line {
                        draft: signal(String::new()),
                        quote: signal(None),
                        predicts: || Some("Add Thursday's times to the README".into()),
                        asks: || "Say more…",
                        field: element_ref(),
                        ready: || true,
                        on_send: |_: String| {},
                        on_talk: None,
                        stop: None,
                        over: None,
                        on_drop: None,
                        takes_return: None,
                    }
                    .build(None::<View>, None::<View>),
                ),
        ))
}

/// The gallery, on the same sample whatever form the window takes.
pub fn gallery() -> impl IntoElement {
    let sample = Sample::new();
    for_form(move || page(content(sample)))
}
