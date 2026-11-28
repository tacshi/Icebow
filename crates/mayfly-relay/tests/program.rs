//! The relay as a person runs it: the program, in a process of its own.
#![cfg(unix)]

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn the_program_says_what_a_host_is_to_be_told_and_ends_well_when_asked() {
    let home = std::env::temp_dir().join(format!("mf-relay-program-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let mut relay = Command::new(env!("CARGO_BIN_EXE_mayfly-relay"))
        .args(["--plain", "127.0.0.1:0"])
        .env("MAYFLY_RELAY_HOME", &home)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // One line on its output, ready to be run on a host: the command, and the relay's address
    // with the token it keeps.
    let mut told = String::new();
    BufReader::new(relay.stdout.take().unwrap()).read_line(&mut told).unwrap();
    let address = told.trim().strip_prefix("mayflyd relay http://").unwrap_or_else(|| panic!("it said: {told}"));
    let (token, place) = address.split_once('@').unwrap();
    assert_eq!(token, std::fs::read_to_string(home.join("token")).unwrap());
    assert!(place.starts_with("127.0.0.1:") && !place.ends_with(":0"), "{place}");
    // It answers there: the page a relay shows a browser.
    let page = Command::new("curl").args(["-s", "-m", "5", &format!("http://{place}/")]).output().unwrap();
    assert!(page.status.success(), "nothing answered at {place}");
    // Asked to end, as a service manager asks, it ends well.
    let asked = Command::new("kill").args(["-TERM", &relay.id().to_string()]).status().unwrap();
    assert!(asked.success());
    let until = Instant::now() + Duration::from_secs(10);
    let ended = loop {
        if let Some(ended) = relay.try_wait().unwrap() {
            break ended;
        }
        if Instant::now() > until {
            let _ = relay.kill();
            panic!("the relay never ended");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(ended.success(), "{ended}");
    let _ = std::fs::remove_dir_all(&home);
}
