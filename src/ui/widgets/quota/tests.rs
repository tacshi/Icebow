use super::*;

fn sample_quota(pct: u8, resets_at_ms: u64, tickets: Option<u32>) -> AgentQuota {
    AgentQuota {
        checked_ms: 1_000_000,
        windows: vec![QuotaWindow {
            id: "5h".into(),
            label: "5-hour".into(),
            remaining_pct: pct,
            window_mins: 300,
            resets_at_ms,
            ..Default::default()
        }],
        reset_tickets: tickets.map(|available| ResetTickets { available, ..Default::default() }),
        credits: None,
        spent: false,
    }
}

#[test]
fn summary_window_pair_returns_five_hour_and_weekly_from_same_pool() {
    let make_window = |id: &str, pool: &str, remaining_pct: u8, window_mins: u64| QuotaWindow {
        id: id.into(),
        label: id.into(),
        remaining_pct,
        window_mins,
        pool: pool.into(),
        ..Default::default()
    };

    let codex = AgentQuota {
        windows: vec![
            make_window("5h", "", 100, 300),
            make_window("7d", "", 60, 10_080),
            make_window("7d_extra", "", 40, 10_080),
        ],
        ..AgentQuota::default()
    };
    let pair = summary_window_pair(&codex).map(|(a, b)| (a.id.as_str(), b.id.as_str()));
    assert_eq!(pair, Some(("5h", "7d")));

    let agy = AgentQuota {
        windows: vec![
            make_window("claude-5h", "Claude/GPT", 10, 300),
            make_window("claude-7d", "Claude/GPT", 20, 10_080),
            make_window("gemini-5h", "Gemini", 85, 300),
            make_window("gemini-7d", "Gemini", 70, 10_080),
        ],
        ..AgentQuota::default()
    };
    let pair = summary_window_pair(&agy).map(|(a, b)| (a.id.as_str(), b.id.as_str()));
    assert_eq!(pair, Some(("gemini-5h", "gemini-7d")));

    let mismatched_pool = AgentQuota {
        windows: vec![make_window("gemini-5h", "Gemini", 85, 300), make_window("claude-7d", "Claude/GPT", 20, 10_080)],
        ..AgentQuota::default()
    };
    assert_eq!(summary_window_pair(&mismatched_pool), None);

    let five_h_only = AgentQuota { windows: vec![make_window("5h", "", 80, 300)], ..AgentQuota::default() };
    assert_eq!(summary_window_pair(&five_h_only), None);

    let weekly_only = AgentQuota { windows: vec![make_window("7d", "", 60, 10_080)], ..AgentQuota::default() };
    assert_eq!(summary_window_pair(&weekly_only), None);
}

#[test]
fn subtitle_and_reset_phrase_format_cleanly() {
    let now = 1_000_000.0;
    let two_hours = 1_000_000 + 2 * 3_600_000 + 14 * 60_000;
    let healthy = sample_quota(72, two_hours, None);
    assert_eq!(quota_subtitle_for(&healthy, "", now), "72% left");

    let low = sample_quota(18, two_hours, Some(2));
    assert_eq!(quota_subtitle_for(&low, "", now), "18% left \u{00b7} resets in 2h 14m");

    let spent = sample_quota(0, two_hours, Some(1));
    assert_eq!(quota_subtitle_for(&spent, "", now), "0% left \u{00b7} resets in 2h 14m");
    assert_eq!(reset_phrase(now, two_hours), "Resets in 2h 14m");
    assert_eq!(reset_phrase(now, 500_000), "Resetting\u{2026}");
    assert_eq!(reset_phrase(now, 0), "");

    let agy = AgentQuota {
        windows: vec![
            QuotaWindow {
                id: "gemini-5h".into(),
                label: "Gemini · 5-hour".into(),
                remaining_pct: 96,
                window_mins: 300,
                resets_at_ms: two_hours,
                pool: "Gemini".into(),
                models: vec!["Gemini Neon".into()],
            },
            QuotaWindow {
                id: "gemini-weekly".into(),
                label: "Gemini · Weekly".into(),
                remaining_pct: 5,
                window_mins: 10_080,
                resets_at_ms: two_hours,
                pool: "Gemini".into(),
                models: vec!["Gemini Neon".into()],
            },
            QuotaWindow {
                id: "3p-5h".into(),
                label: "Claude/GPT · 5-hour".into(),
                remaining_pct: 100,
                window_mins: 300,
                resets_at_ms: two_hours,
                pool: "Claude/GPT".into(),
                models: vec!["Claude Opus 5.5".into()],
            },
            QuotaWindow {
                id: "3p-weekly".into(),
                label: "Claude/GPT · Weekly".into(),
                remaining_pct: 0,
                window_mins: 10_080,
                resets_at_ms: 1_000_000 + 43 * 3_600_000,
                pool: "Claude/GPT".into(),
                models: vec!["Claude Opus 5.5".into()],
            },
        ],
        ..AgentQuota::default()
    };
    assert_eq!(quota_subtitle_for(&agy, "Gemini Neon", now), "5% left \u{00b7} resets in 2h 14m");
    assert_eq!(quota_subtitle_for(&agy, "", now), "5% left \u{00b7} resets in 2h 14m");
    assert_eq!(quota_subtitle_for(&agy, "Claude Opus 5.5", now), "0% left \u{00b7} resets in 1d 19h");
}

#[test]
fn worst_tone_and_button_label_summarize_entries() {
    let now = 1_000_000.0;
    let healthy = QuotaEntry {
        id: "claude".into(),
        name: "Claude Code".into(),
        glyph: Icon::Claude,
        quota: Some(sample_quota(80, 0, None)),
        host: None,
    };
    let low = QuotaEntry {
        id: "agy".into(),
        name: "Antigravity".into(),
        glyph: Icon::Antigravity,
        quota: Some(sample_quota(5, 0, None)),
        host: None,
    };
    let spent = QuotaEntry {
        id: "codex".into(),
        name: "Codex".into(),
        glyph: Icon::OpenAi,
        quota: Some(sample_quota(0, 0, None)),
        host: None,
    };
    let failed =
        QuotaEntry { id: "claude".into(), name: "Claude Code".into(), glyph: Icon::Claude, quota: None, host: None };
    assert_eq!(quota_button_spoken(&[]), "Quota");
    assert_eq!(quota_button_spoken(&[spent, low]), "Agent quota: Codex 0% left, Antigravity 5% left");
    assert_eq!(quota_button_spoken(&[failed]), "Agent quota: Claude Code unavailable");
    assert_eq!(updated_phrase(&[healthy], now + 120_000.0), "Updated 2 min ago");
}

#[test]
fn collapsed_strip_shows_three_providers_on_one_line_with_agy_gemini_five_hour() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn StripHarness() -> impl IntoElement {
        let entries = move || {
            vec![
                QuotaEntry {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    glyph: Icon::Claude,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![
                            QuotaWindow {
                                id: "5h".into(),
                                label: "5-hour".into(),
                                remaining_pct: 92,
                                window_mins: 300,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "7d".into(),
                                label: "Weekly".into(),
                                remaining_pct: 75,
                                window_mins: 10_080,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    host: None,
                },
                QuotaEntry {
                    id: "codex".into(),
                    name: "Codex".into(),
                    glyph: Icon::OpenAi,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![QuotaWindow {
                            id: "7d".into(),
                            label: "Weekly".into(),
                            remaining_pct: 79,
                            window_mins: 10_080,
                            resets_at_ms: 0,
                            ..Default::default()
                        }],
                        ..AgentQuota::default()
                    }),
                    host: None,
                },
                QuotaEntry {
                    id: "agy".into(),
                    name: "Antigravity".into(),
                    glyph: Icon::Antigravity,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![
                            QuotaWindow {
                                id: "gemini-5h".into(),
                                label: "Gemini \u{00b7} 5-hour".into(),
                                remaining_pct: 45,
                                window_mins: 300,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "gemini-7d".into(),
                                label: "Gemini \u{00b7} Weekly".into(),
                                remaining_pct: 56,
                                window_mins: 10_080,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "claude-5h".into(),
                                label: "Claude/GPT \u{00b7} 5-hour".into(),
                                remaining_pct: 0,
                                window_mins: 300,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "claude-7d".into(),
                                label: "Claude/GPT \u{00b7} Weekly".into(),
                                remaining_pct: 50,
                                window_mins: 10_080,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    host: None,
                },
            ]
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let mut config = EngineConfig::new(Root::of::<StripHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(300.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-toggle").unwrap();
    // Collapsed state shows dual rings with tightest in-pool %: Claude min(92,75)=75%, Codex 79%, Agy Gemini min(45,56)=45%.
    app.wait_for("75%").unwrap();
    app.wait_for("79%").unwrap();
    app.wait_for("45%").unwrap();
    assert_eq!(app.screen().count("0%").unwrap(), 0, "collapsed strip should omit Agy Claude/GPT 5h");
    assert_eq!(app.screen().count("92%").unwrap(), 0, "3+ ring label should show tightest in-pool window");
    assert_eq!(app.screen().count("Spent").unwrap(), 0, "should render 0% instead of Spent");

    // All three provider rings sit on the same horizontal row with matching square bounds.
    let claude_ring = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
    let codex_ring = app.screen().layout("id:quota-meter-codex").unwrap().unwrap().bounds;
    let agy_ring = app.screen().layout("id:quota-meter-agy").unwrap().unwrap().bounds;
    assert!(
        (claude_ring.origin.y.0 - codex_ring.origin.y.0).abs() < 0.5
            && (codex_ring.origin.y.0 - agy_ring.origin.y.0).abs() < 0.5,
        "all three provider rings should share one row: claude={claude_ring:?}, codex={codex_ring:?}, agy={agy_ring:?}"
    );
    assert!(
        claude_ring.origin.x.0 + claude_ring.size.width.0 < codex_ring.origin.x.0
            && codex_ring.origin.x.0 + codex_ring.size.width.0 < agy_ring.origin.x.0,
        "rings should flow left-to-right on the row: claude={claude_ring:?}, codex={codex_ring:?}, agy={agy_ring:?}"
    );
    assert!(
        (claude_ring.size.width.0 - codex_ring.size.width.0).abs() < 0.5
            && (codex_ring.size.width.0 - agy_ring.size.width.0).abs() < 0.5
            && (claude_ring.size.width.0 - claude_ring.size.height.0).abs() < 0.5,
        "all three rings should be equal squares: claude={claude_ring:?}, codex={codex_ring:?}, agy={agy_ring:?}"
    );

    // Expand and verify Claude 5h (92%), Claude/GPT 5-hour (0%), and weekly limits appear in the expanded breakdown.
    app.press("id:quota-toggle").unwrap();
    app.wait_for("Claude/GPT \u{00b7} 5-hour").unwrap();
    app.wait_for("0%").unwrap();
    app.wait_for("92%").unwrap();
    assert_eq!(app.screen().count("Spent").unwrap(), 0, "expanded view should render 0% instead of Spent");
}

#[test]
fn two_providers_collapsed_strip_shows_dual_rings_with_five_hour_and_weekly() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn PairRingsHarness() -> impl IntoElement {
        let entries = move || {
            vec![
                QuotaEntry {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    glyph: Icon::Claude,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![
                            QuotaWindow {
                                id: "5h".into(),
                                label: "5-hour".into(),
                                remaining_pct: 84,
                                window_mins: 300,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "7d".into(),
                                label: "Weekly".into(),
                                remaining_pct: 68,
                                window_mins: 10_080,
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    host: Some("ROCKYPC".into()),
                },
                QuotaEntry {
                    id: "agy".into(),
                    name: "Antigravity".into(),
                    glyph: Icon::Antigravity,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![
                            QuotaWindow {
                                id: "gemini-5h".into(),
                                label: "Gemini \u{00b7} 5-hour".into(),
                                remaining_pct: 93,
                                window_mins: 300,
                                pool: "Gemini".into(),
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "gemini-weekly".into(),
                                label: "Gemini \u{00b7} Weekly".into(),
                                remaining_pct: 74,
                                window_mins: 10_080,
                                pool: "Gemini".into(),
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    host: None,
                },
            ]
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let mut config = EngineConfig::new(Root::of::<PairRingsHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(300.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-toggle").unwrap();
    app.wait_for("84%").unwrap();
    app.wait_for("68%").unwrap();
    app.wait_for("93%").unwrap();
    app.wait_for("74%").unwrap();
    assert_eq!(app.screen().count("5h").unwrap(), 2);
    assert_eq!(app.screen().count("7d").unwrap(), 2);

    let claude_ring = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
    let agy_ring = app.screen().layout("id:quota-meter-agy").unwrap().unwrap().bounds;
    assert!((claude_ring.origin.y.0 - agy_ring.origin.y.0).abs() < 0.5);
    assert!((claude_ring.size.width.0 - RING).abs() < 0.5);
    assert!((agy_ring.size.width.0 - RING).abs() < 0.5);
    // Both readings fit within the ring's height, so two providers are as short as three.
    let strip = app.screen().layout("id:quota-toggle").unwrap().unwrap().bounds;
    assert!(strip.size.height.0 <= 40.5, "collapsed strip should stay compact: {strip:?}");
}

#[test]
fn three_full_quotas_fit_beside_their_rings_in_the_desktop_sidebar() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn FullStripHarness() -> impl IntoElement {
        let entries = move || {
            ["claude", "codex", "agy"]
                .map(|id| QuotaEntry {
                    id: id.into(),
                    name: id.into(),
                    glyph: Icon::Claude,
                    quota: Some(sample_quota(100, 0, None)),
                    host: None,
                })
                .to_vec()
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(320.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let mut config = EngineConfig::new(Root::of::<FullStripHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(340.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-meter-agy").unwrap();
    assert_eq!(app.screen().count("left").unwrap(), 3);

    let strip = app.screen().layout("id:quota-toggle").unwrap().unwrap().bounds;
    assert!(strip.size.height.0 <= 40.5, "collapsed strip should stay compact: {strip:?}");
    let first = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
    assert!(first.origin.x.0 >= strip.origin.x.0, "cells should not spill out of the strip: {first:?} {strip:?}");
}

#[test]
fn single_provider_collapsed_strip_omits_provider_name() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn SingleStripHarness() -> impl IntoElement {
        let entries = move || {
            vec![QuotaEntry {
                id: "agy".into(),
                name: "Antigravity".into(),
                glyph: Icon::Antigravity,
                quota: Some(AgentQuota {
                    checked_ms: 1_000_000,
                    windows: vec![
                        QuotaWindow {
                            id: "gemini-5h".into(),
                            label: "Gemini \u{00b7} 5-hour".into(),
                            remaining_pct: 81,
                            window_mins: 300,
                            resets_at_ms: 0,
                            ..Default::default()
                        },
                        QuotaWindow {
                            id: "claude-5h".into(),
                            label: "Claude/GPT \u{00b7} 5-hour".into(),
                            remaining_pct: 100,
                            window_mins: 300,
                            resets_at_ms: 0,
                            ..Default::default()
                        },
                    ],
                    ..AgentQuota::default()
                }),
                host: None,
            }]
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SingleStripHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(300.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-toggle").unwrap();
    app.wait_for("81%").unwrap();
    assert_eq!(app.screen().count("100%").unwrap(), 0, "collapsed agy chip should only show Gemini 5h");
    assert_eq!(app.screen().count("Antigravity").unwrap(), 0, "collapsed strip should not show provider name");

    // A lone agent renders one inline bar.
    let bar = app.screen().layout("id:quota-meter-agy").unwrap().unwrap().bounds;
    assert!(bar.size.width.0 > 100.0, "lone bar should expand inline: {bar:?}");

    app.press("id:quota-toggle").unwrap();
    app.wait_for("Antigravity").unwrap();
    app.wait_for("100%").unwrap();
}

#[test]
fn single_provider_collapsed_strip_shows_five_hour_and_weekly_on_one_line() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn SinglePairHarness() -> impl IntoElement {
        let entries = move || {
            vec![QuotaEntry {
                id: "codex".into(),
                name: "Codex".into(),
                glyph: Icon::OpenAi,
                quota: Some(AgentQuota {
                    checked_ms: 1_000_000,
                    windows: vec![
                        QuotaWindow {
                            id: "codex:primary".into(),
                            label: "5-hour".into(),
                            remaining_pct: 100,
                            window_mins: 300,
                            resets_at_ms: 0,
                            ..Default::default()
                        },
                        QuotaWindow {
                            id: "codex:secondary".into(),
                            label: "Weekly".into(),
                            remaining_pct: 60,
                            window_mins: 10_080,
                            resets_at_ms: 0,
                            ..Default::default()
                        },
                    ],
                    ..AgentQuota::default()
                }),
                host: None,
            }]
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let codex_entry = QuotaEntry {
        id: "codex".into(),
        name: "Codex".into(),
        glyph: Icon::OpenAi,
        quota: Some(AgentQuota {
            checked_ms: 1_000_000,
            windows: vec![
                QuotaWindow {
                    id: "codex:primary".into(),
                    label: "5-hour".into(),
                    remaining_pct: 100,
                    window_mins: 300,
                    ..Default::default()
                },
                QuotaWindow {
                    id: "codex:secondary".into(),
                    label: "Weekly".into(),
                    remaining_pct: 60,
                    window_mins: 10_080,
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        }),
        host: None,
    };
    assert_eq!(quota_button_spoken(&[codex_entry]), "Agent quota: Codex 5-hour 100% left, weekly 60% left");

    let mut config = EngineConfig::new(Root::of::<SinglePairHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(300.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-toggle").unwrap();
    app.wait_for("5h").unwrap();
    app.wait_for("100%").unwrap();
    app.wait_for("7d").unwrap();
    app.wait_for("60%").unwrap();
    assert_eq!(app.screen().count("Codex").unwrap(), 0, "collapsed strip should not show provider name");

    // Both meters sit on one horizontal row with matching widths.
    let bar_5h = app.screen().layout("id:quota-meter-codex-5h").unwrap().unwrap().bounds;
    let bar_7d = app.screen().layout("id:quota-meter-codex-7d").unwrap().unwrap().bounds;
    assert!(
        (bar_5h.origin.y.0 - bar_7d.origin.y.0).abs() < 0.5,
        "5h and 7d bars should share one row: 5h={bar_5h:?}, 7d={bar_7d:?}"
    );
    assert!(
        bar_5h.origin.x.0 + bar_5h.size.width.0 < bar_7d.origin.x.0,
        "5h bar should sit to the left of 7d bar: 5h={bar_5h:?}, 7d={bar_7d:?}"
    );
    assert!(
        (bar_5h.size.width.0 - bar_7d.size.width.0).abs() < 0.5,
        "5h and 7d bars should match width: 5h={bar_5h:?}, 7d={bar_7d:?}"
    );

    app.press("id:quota-toggle").unwrap();
    app.wait_for("Codex").unwrap();
    app.wait_for("5-hour").unwrap();
    app.wait_for("Weekly").unwrap();
}

#[test]
fn phone_quota_capsule_button_opens_and_closes_sheet() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use crate::ui::layout::{BarButton, capsule};

    #[component]
    fn PhoneQuotaHarness() -> impl IntoElement {
        let open = signal(false);
        let refreshes = signal(0_usize);
        let entries = move || {
            vec![
                QuotaEntry {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    glyph: Icon::Claude,
                    quota: Some(sample_quota(0, 1_000_000 + 3_600_000, None)),
                    host: None,
                },
                QuotaEntry {
                    id: "agy".into(),
                    name: "Antigravity".into(),
                    glyph: Icon::Antigravity,
                    quota: Some(sample_quota(5, 1_000_000 + 7_200_000, Some(1))),
                    host: None,
                },
            ]
        };
        let btn = BarButton::new(
            "open-quota",
            Icon::Gauge,
            "gauge.medium",
            move || quota_button_spoken(&entries()),
            move || open.set(true),
        );
        view()
            .flex_1()
            .child(capsule([btn]))
            .child(text(move || format!("refreshes:{}", refreshes.get())).test_id("refresh-count"))
            .child(when(
                move || open.get(),
                move || {
                    quota_sheet(
                        entries,
                        || 1_000_000.0 + 120_000.0,
                        || false,
                        move || refreshes.update(|n| *n += 1),
                        move || open.set(false),
                    )
                },
            ))
    }

    let mut config = EngineConfig::new(Root::of::<PhoneQuotaHarness>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:open-quota").unwrap();
    let size = app.screen().layout("id:open-quota").unwrap().unwrap().bounds.size;
    assert!(size.width.0 >= 44.0 && size.height.0 >= 44.0, "touch target too small: {size:?}");
    app.press("id:open-quota").unwrap();
    app.wait_for("id:quota-sheet").unwrap();
    app.wait_for("Claude Code").unwrap();
    app.wait_for("Antigravity").unwrap();
    app.wait_for("5%").unwrap();
    app.wait_for("1 reset ticket").unwrap();
    app.wait_for("Updated 2 min ago").unwrap();
    app.press("label:Refresh quota").unwrap();
    app.wait_for("text:refreshes:1").unwrap();
    app.press("label:Back to sessions").unwrap();
    app.wait_for_gone("id:quota-sheet", std::time::Duration::from_secs(3)).unwrap();
}

#[test]
fn pack_strip_rows_balances_more_than_four_providers() {
    assert_eq!(pack_strip_rows(0), Vec::<Vec<usize>>::new());
    assert_eq!(pack_strip_rows(1), vec![vec![0]]);
    assert_eq!(pack_strip_rows(2), vec![vec![0, 1]]);
    assert_eq!(pack_strip_rows(3), vec![vec![0, 1, 2]]);
    assert_eq!(pack_strip_rows(4), vec![vec![0, 1, 2, 3]]);
    assert_eq!(pack_strip_rows(5), vec![vec![0, 1, 2], vec![3, 4]]);
    assert_eq!(pack_strip_rows(6), vec![vec![0, 1, 2], vec![3, 4, 5]]);
    assert_eq!(pack_strip_rows(7), vec![vec![0, 1, 2, 3], vec![4, 5, 6]]);
    assert_eq!(pack_strip_rows(8), vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]]);
}

#[test]
fn progress_ramp_interpolates_from_green_to_red() {
    assert_eq!(sample_ramp(100, &RAMP_LIGHT), 0x1E9E52);
    assert_eq!(sample_ramp(55, &RAMP_LIGHT), 0xD99B00);
    assert_eq!(sample_ramp(25, &RAMP_LIGHT), 0xDF5E14);
    assert_eq!(sample_ramp(0, &RAMP_LIGHT), 0xC42B1E);

    assert_eq!(sample_ramp(100, &RAMP_DARK), 0x3ECF7A);
    assert_eq!(sample_ramp(55, &RAMP_DARK), 0xF2C94C);
    assert_eq!(sample_ramp(25, &RAMP_DARK), 0xFB923C);
    assert_eq!(sample_ramp(0, &RAMP_DARK), 0xFF645C);

    let mid = sample_ramp(78, &RAMP_LIGHT);
    assert_ne!(mid, 0x1E9E52);
    assert_ne!(mid, 0xD99B00);
    assert_eq!(progress_color(50, true), progress_color(0, false));
}

#[test]
fn reset_ticket_use_requires_inline_confirmation() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;
    use std::sync::{Arc, Mutex};

    static USED: std::sync::OnceLock<Arc<Mutex<Vec<Option<String>>>>> = std::sync::OnceLock::new();
    let used = USED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    used.lock().unwrap().clear();

    #[component]
    fn TicketHarness() -> impl IntoElement {
        let confirming: Signal<Option<String>> = signal(None);
        let used = USED.get().unwrap().clone();
        let quota = AgentQuota {
            checked_ms: 1_000_000,
            windows: vec![QuotaWindow {
                id: "codex:primary".into(),
                label: "5-hour".into(),
                remaining_pct: 17,
                window_mins: 300,
                resets_at_ms: 2_000_000,
                ..Default::default()
            }],
            reset_tickets: Some(ResetTickets {
                available: 1,
                next_expires_ms: 8_000_000,
                items: vec![icebow_proto::ResetTicket {
                    id: "credit-1".into(),
                    title: "Full reset (Weekly + 5 hr)".into(),
                    expires_at_ms: 8_000_000,
                }],
            }),
            ..Default::default()
        };
        let action = UseTicketAction { confirming, on_use: Rc::new(move |id| used.lock().unwrap().push(id)) };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(420.0)).p_3().child(quota_details_with(&quota, 1_000_000.0, Some(action.clone())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TicketHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("Full reset (Weekly + 5 hr)").unwrap();
    app.wait_for("Exp. 1h 56m").unwrap();
    let before_h = app
        .screen()
        .layout("label:Use reset ticket: Full reset (Weekly + 5 hr)")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .height
        .0;
    assert!((30.0..=36.0).contains(&before_h), "expected sleek desktop ticket stub height, got {before_h}");

    app.press("Use").unwrap();
    assert!(used.lock().unwrap().is_empty(), "first tap should only reveal confirmation");
    app.wait_for("Confirm").unwrap();
    app.wait_for_gone("Exp. 1h 56m", std::time::Duration::from_secs(2)).unwrap();
    app.press("Cancel").unwrap();
    assert!(used.lock().unwrap().is_empty(), "cancel must not redeem the ticket");
    app.wait_for("Exp. 1h 56m").unwrap();

    app.press("Use").unwrap();
    app.wait_for("Confirm").unwrap();
    app.press("Confirm").unwrap();
    assert_eq!(*used.lock().unwrap(), vec![Some("credit-1".to_owned())]);
}

#[test]
fn reset_ticket_summary_strip_fallback_and_mobile_touch_target() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;
    use std::sync::{Arc, Mutex};

    static SUMMARY_USED: std::sync::OnceLock<Arc<Mutex<Vec<Option<String>>>>> = std::sync::OnceLock::new();
    let used = SUMMARY_USED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    used.lock().unwrap().clear();

    #[component]
    fn SummaryTicketHarness() -> impl IntoElement {
        let confirming: Signal<Option<String>> = signal(None);
        let used = SUMMARY_USED.get().unwrap().clone();
        let quota = AgentQuota {
            checked_ms: 1_000_000,
            windows: vec![QuotaWindow {
                id: "codex:primary".into(),
                label: "5-hour".into(),
                remaining_pct: 40,
                window_mins: 300,
                resets_at_ms: 2_000_000,
                ..Default::default()
            }],
            reset_tickets: Some(ResetTickets { available: 2, next_expires_ms: 8_000_000, items: Vec::new() }),
            ..Default::default()
        };
        let action = UseTicketAction { confirming, on_use: Rc::new(move |id| used.lock().unwrap().push(id)) };
        view().flex_1().w(px(360.0)).p_3().child(quota_details_with(&quota, 1_000_000.0, Some(action)))
    }

    let mut config = EngineConfig::new(Root::of::<SummaryTicketHarness>());
    config.environment.os = Os::Ios;
    config.viewport = ViewportSize::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("2 reset tickets").unwrap();
    app.wait_for("Expires in 1h 56m").unwrap();
    let stub_size = app.screen().layout("label:Use reset ticket").unwrap().unwrap().bounds.size;
    assert!(
        stub_size.width.0 >= 44.0 && stub_size.height.0 >= 42.0,
        "mobile ticket stub touch target too small: {stub_size:?}"
    );

    app.press("label:Use reset ticket").unwrap();
    app.wait_for("Confirm").unwrap();
    app.press("Confirm").unwrap();
    assert_eq!(*used.lock().unwrap(), vec![None]);
}

#[test]
fn phone_quota_sheet_renders_compact_reset_ticket_summary_pill() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn PhoneSheetTicketsHarness() -> impl IntoElement {
        let entries = move || {
            vec![QuotaEntry {
                id: "codex".into(),
                name: "Codex".into(),
                glyph: Icon::OpenAi,
                quota: Some(AgentQuota {
                    checked_ms: 1_000_000,
                    windows: vec![QuotaWindow {
                        id: "5h".into(),
                        label: "5-hour".into(),
                        remaining_pct: 100,
                        window_mins: 300,
                        resets_at_ms: 1_000_000 + 5 * 3_600_000,
                        ..Default::default()
                    }],
                    reset_tickets: Some(ResetTickets {
                        available: 2,
                        next_expires_ms: 1_000_000 + 4 * 86_400_000 + 10 * 3_600_000,
                        items: vec![
                            icebow_proto::ResetTicket {
                                id: "t1".into(),
                                title: "Full reset (Weekly + 5 hr)".into(),
                                expires_at_ms: 1_000_000 + 4 * 86_400_000 + 10 * 3_600_000,
                            },
                            icebow_proto::ResetTicket {
                                id: "t2".into(),
                                title: "Full reset (Weekly + 5 hr)".into(),
                                expires_at_ms: 1_000_000 + 17 * 86_400_000 + 23 * 3_600_000,
                            },
                        ],
                    }),
                    credits: Some(QuotaCredits { unlimited: false, balance: "$2.9K".into() }),
                    spent: false,
                }),
                host: None,
            }]
        };
        view().flex_1().child(quota_sheet(entries, || 1_000_000.0, || false, || {}, || {}))
    }

    let mut config = EngineConfig::new(Root::of::<PhoneSheetTicketsHarness>());
    config.environment.os = Os::Ios;
    config.viewport = ViewportSize::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:quota-sheet").unwrap();
    app.wait_for("2 reset tickets").unwrap();
    app.wait_for("Expires in 4d 10h").unwrap();
    assert_eq!(
        app.screen().count("Full reset (Weekly + 5 hr)").unwrap(),
        0,
        "quota sheet should show compact summary pill instead of per-ticket item cards"
    );
    assert_eq!(app.screen().count("Exp. 4d 10h").unwrap(), 0, "quota sheet should use the summary pill expiry format");

    let count_bounds = app.screen().layout("2 reset tickets").unwrap().unwrap().bounds;
    let expiry_bounds = app.screen().layout("Expires in 4d 10h").unwrap().unwrap().bounds;
    assert!(
        (count_bounds.origin.y.0 - expiry_bounds.origin.y.0).abs() < 2.0,
        "count and expiry should sit on the same compact pill row: count={count_bounds:?}, expiry={expiry_bounds:?}"
    );
    assert!(
        count_bounds.origin.x.0 + count_bounds.size.width.0 < expiry_bounds.origin.x.0,
        "expiry should sit to the right of count: count={count_bounds:?}, expiry={expiry_bounds:?}"
    );
}

#[test]
fn strip_stays_visible_with_retry_note_when_supported_provider_fetch_fails() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn FailedFetchHarness() -> impl IntoElement {
        let entries = move || {
            vec![QuotaEntry {
                id: "claude".into(),
                name: "Claude Code".into(),
                glyph: Icon::Claude,
                quota: None,
                host: None,
            }]
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let mut config = EngineConfig::new(Root::of::<FailedFetchHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(300.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-toggle").unwrap();
    app.wait_for(UNKNOWN).unwrap();
    let bar = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
    assert!(bar.size.width.0 > 100.0, "lone failed-fetch bar should expand inline: {bar:?}");

    app.press("id:quota-toggle").unwrap();
    app.wait_for("Claude Code").unwrap();
    app.wait_for(UNKNOWN_NOTE).unwrap();
    app.wait_for("label:Refresh quota").unwrap();
}

#[test]
fn expanded_strip_shows_source_host_only_when_provided() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    #[component]
    fn FleetHostHarness() -> impl IntoElement {
        let entries = move || {
            vec![
                QuotaEntry {
                    id: "claude-agent-acp".into(),
                    name: "Claude Code".into(),
                    glyph: Icon::Claude,
                    quota: Some(sample_quota(64, 0, None)),
                    host: Some("ROCKYPC".into()),
                },
                QuotaEntry {
                    id: "agy".into(),
                    name: "Antigravity".into(),
                    glyph: Icon::Antigravity,
                    quota: Some(sample_quota(95, 0, None)),
                    host: None,
                },
            ]
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
        })
    }

    let mut config = EngineConfig::new(Root::of::<FleetHostHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(300.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:quota-toggle").unwrap();
    app.wait_for("64%").unwrap();
    app.wait_for("95%").unwrap();
    assert_eq!(app.screen().count("ROCKYPC").unwrap(), 0, "collapsed strip must stay clean without host names");

    app.press("id:quota-toggle").unwrap();
    app.wait_for("Claude Code").unwrap();
    app.wait_for("Antigravity").unwrap();
    app.wait_for("ROCKYPC").unwrap();
    assert_eq!(app.screen().count("ROCKYPC").unwrap(), 1, "only remote-only provider should show host attribution");
}
