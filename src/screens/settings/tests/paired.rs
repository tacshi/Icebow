//! Headless UI tests for what Settings says of each paired computer.

use icebow_client::{Link, Update};
use icebow_proto::{Computer, HostId, HostSettings};
use nsh_core::{geometry::Points, platform::Os, prelude::*};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use crate::desk::Desk;

#[test]
fn each_computer_says_that_leads_move_teammates_to_it_unasked_by_its_name() -> Result<(), String> {
    #[component]
    fn MovesUnasked() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-settings-moves-unasked-{}", std::process::id()));
        let (mac_home, pc_home) = (root.join("mac"), root.join("pc"));
        let pc_id = HostId("b".repeat(64));
        for home in [&mac_home, &pc_home] {
            let _ = std::fs::create_dir_all(home);
        }
        let paired = serde_json::json!({ "host": pc_id.0, "reach": [] });
        std::fs::write(pc_home.join("host.json"), paired.to_string()).unwrap();
        let desk = Desk::test_with_homes(&[mac_home, pc_home]);
        let hosts = untracked(|| desk.hosts());
        let (mac, pc) = (hosts[0], hosts[1]);
        for (host, name) in [(mac, "RockyMac"), (pc, "ROCKYPC")] {
            host.hear_for_test(Update::Link(Link::Connected));
            host.hear_for_test(Update::Host(name.into()));
            let moves_unasked = name == "RockyMac";
            let settings = HostSettings { name: name.into(), moves_unasked, ..HostSettings::default() };
            host.hear_for_test(Update::Settings(Box::new(settings)));
        }
        let known =
            Computer { id: pc_id, name: "ROCKYPC".into(), unasked: false, moves_unasked: true, reach: Vec::new() };
        mac.hear_for_test(Update::Computers(vec![known]));
        cleanup(move || {
            mac.end();
            pc.end();
            let _ = std::fs::remove_dir_all(&root);
        });
        let open = signal(Some(super::super::PROJECTS));
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(move || view().w(px(720.0)).p_4().child(super::super::paired_here(desk, mac, open)))
    }

    let mut config = EngineConfig::new(Root::of::<MovesUnasked>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(760.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("text:Team leads here can move teammates to ROCKYPC without asking.")?;
    app.wait_for("text:Team leads here can move teammates to this computer without asking.")?;
    assert_eq!(app.screen().count("id:ask-before-moving")?, 2);
    Ok(())
}
