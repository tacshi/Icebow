use super::*;

fn agent(name: &str, version: &str) -> AgentOffer {
    AgentOffer { id: name.to_lowercase(), name: name.to_owned(), version: version.to_owned(), ..AgentOffer::default() }
}

#[test]
fn a_path_under_the_hosts_home_is_written_from_a_tilde_and_any_other_as_it_is() {
    assert_eq!(from_home("/Users/ada/Code/alton", "/Users/ada"), "~/Code/alton");
    assert_eq!(from_home("/Users/ada", "/Users/ada/"), "~");
    assert_eq!(from_home("/Users/adam/Code", "/Users/ada"), "/Users/adam/Code");
    assert_eq!(from_home("/opt/work", "/Users/ada"), "/opt/work");
    assert_eq!(from_home(r"C:\Users\Ada\code\alton", r"C:\Users\Ada"), r"~\code\alton");
    assert_eq!(from_home(r"E:\projects\alton", r"C:\Users\Ada"), r"E:\projects\alton");
    assert_eq!(from_home("/srv/x", "/"), "/srv/x");
}

#[test]
fn once_the_host_has_updated_its_agents_the_screen_says_what_it_brought_or_what_went_wrong() {
    let before = [agent("Claude", "0.113.0"), agent("Codex", "2.12.1")];
    assert_eq!(updated(&before, &before), "The agents Alton installed are up to date.");
    let now = [agent("Claude", "0.114.0"), agent("Codex", "2.13.0")];
    assert_eq!(updated(&before, &now), "Updated Claude to 0.114.0 and Codex to 2.13.0.");
    let failed = [AgentOffer { trouble: "Alton could not download Claude.".into(), ..agent("Claude", "0.113.0") }];
    assert_eq!(updated(&before, &failed), "Alton could not download Claude.");
    assert_eq!(updated(&failed, &failed), "The agents Alton installed are up to date.");
    let none = [agent("Claude", ""), agent("Codex", "")];
    assert!(updated(&none, &none).starts_with("Alton has installed no agents here"));
}

#[test]
fn linked_file_names_strip_fragments_and_decode_percent_escapes() {
    assert_eq!(linked_file_name("file:///Users/ada/.gemini/antigravity-cli/brain/id/walkthrough.md"), "walkthrough.md");
    assert_eq!(linked_file_name("file:///Users/ada/my%20notes.md#L10-L20"), "my notes.md");
    assert_eq!(linked_file_name(r"C:\Users\ada\walkthrough.md#L1"), "walkthrough.md");
}

#[test]
fn picture_data_uri_handles_data_and_file_uris() {
    let bg = [0x1D, 0x1D, 0x1B];
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
    let expected = nsh_core::platform::clipboard::data_uri("image/png", &png);
    assert_eq!(picture_data_uri(&expected, bg).unwrap(), expected);

    let path = std::env::temp_dir().join(format!("alton-copy-test-{}.png", std::process::id()));
    std::fs::write(&path, png).unwrap();
    let file_uri = nsh_core::platform::clipboard::file_url(&path.to_string_lossy());
    assert_eq!(picture_data_uri(&file_uri, bg).unwrap(), expected);
    assert_eq!(picture_data_uri(&path.to_string_lossy(), bg).unwrap(), expected);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn svg_sketches_rasterize_to_png_for_copy_and_save() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 60"><rect x="10" y="10" width="80" height="40" fill="#4f8ef7"/></svg>"##;
    let encoded = format!(
        "data:image/svg+xml,{}",
        svg.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    );
    let (bytes, ext) = picture_bytes(&encoded, [0x1D, 0x1D, 0x1B]).unwrap();
    assert_eq!(ext, "png");
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
    let uri = picture_data_uri(&encoded, [0x1D, 0x1D, 0x1B]).unwrap();
    assert!(uri.starts_with("data:image/png;base64,"));
    assert_eq!(picture_file_name("Architecture: Mobile / Sketch", "png"), "Architecture- Mobile - Sketch.png");
    assert_eq!(picture_file_name("diagram.svg", "png"), "diagram.png");
    assert_eq!(picture_file_name("", "png"), "Picture.png");
}

fn pending_start(shown: bool) -> PendingStart {
    PendingStart {
        session: None,
        summary: SessionSummary {
            role_hooks_muted: false,
            pinned: false,
            id: SessionId(STARTING_ID.to_owned()),
            title: "New chat".to_owned(),
            asked: Some("New chat".to_owned()),
            projects: Vec::new(),
            state: SessionState::Running,
            says: "Starting".to_owned(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
        },
        shown,
    }
}

#[test]
fn switching_away_from_a_starting_session_prevents_jumping_back_when_it_starts() {
    let w136 = SessionId("w136".to_owned());

    // Still viewing the optimistic starting session (not yet in sessions list): follow and keep
    // the optimistic summary keyed by the real id until `Update::Sessions` arrives.
    let mut starting = Some(pending_start(true));
    assert!(resolve_started(&mut starting, &w136, false));
    let pending = starting.as_ref().expect("pending summary kept until sessions list includes it");
    assert_eq!(pending.session.as_ref(), Some(&w136));
    assert_eq!(pending.summary.id, w136);

    // Still viewing the optimistic starting session, and `Update::Sessions` already included it:
    // follow and clear `starting`.
    let mut starting = Some(pending_start(true));
    assert!(resolve_started(&mut starting, &w136, true));
    assert!(starting.is_none());

    // Already switched away (`shown == false`) before the host answered: do not jump back, and
    // clear `starting` immediately whether or not `Update::Sessions` has arrived yet.
    let mut starting = Some(pending_start(false));
    assert!(!resolve_started(&mut starting, &w136, false));
    assert!(starting.is_none());

    let mut starting = Some(pending_start(false));
    assert!(!resolve_started(&mut starting, &w136, true));
    assert!(starting.is_none());

    // No pending optimistic start (e.g., fork or GitHub start): follow the started session.
    let mut starting = None;
    assert!(resolve_started(&mut starting, &w136, false));
    assert!(starting.is_none());
}

#[test]
fn open_branch_strips_legacy_worktree_prefixes_while_preserving_plain_id_and_custom_branches() {
    assert_eq!(send::normalize_open_branch("w1198", "w1198".into()), "w1198");
    assert_eq!(send::normalize_open_branch("w1198", "wt/w1198".into()), "w1198");
    assert_eq!(send::normalize_open_branch("w159", "alton/w159".into()), "w159");
    assert_eq!(send::normalize_open_branch("w1200", "fix/oauth".into()), "fix/oauth");
    assert_eq!(send::normalize_open_branch("w1198", "wt/w1199".into()), "wt/w1199");
}

#[test]
fn remote_host_refreshes_computers_even_when_devices_event_keeps_same_ids_after_join() {
    let pc = Device { id: DeviceId("pc".into()), name: "ROCKYPC".into(), added_ms: 1, here: true };
    let prev = vec![pc.clone()];
    let next = vec![pc];

    // Local host only needs to re-query when device IDs actually change.
    assert!(!Host::should_refresh_computers_on_devices(false, &prev, &next));
    // Remote client (e.g. iPhone paired to Mac) must re-query so `Call::Join`'s `Event::Devices`
    // immediately reveals the newly joined computer even though `Open::Pair` already added its ID.
    assert!(Host::should_refresh_computers_on_devices(true, &prev, &next));
}
