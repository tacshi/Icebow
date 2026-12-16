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
    let mut relay = Command::new(env!("CARGO_BIN_EXE_icebow-relay"))
        .args(["--plain", "127.0.0.1:0"])
        .env("ICEBOW_RELAY_HOME", &home)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut told = String::new();
    BufReader::new(relay.stdout.take().unwrap()).read_line(&mut told).unwrap();
    let address = told.trim().strip_prefix("icebowd relay http://").unwrap_or_else(|| panic!("it said: {told}"));
    let (token, place) = address.split_once('@').unwrap();
    assert_eq!(token, std::fs::read_to_string(home.join("token")).unwrap());
    assert!(place.starts_with("127.0.0.1:") && !place.ends_with(":0"), "{place}");
    let page = Command::new("curl").args(["-s", "-m", "5", &format!("http://{place}/")]).output().unwrap();
    assert!(page.status.success(), "nothing answered at {place}");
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

#[test]
fn print_address_prints_url_and_honors_env_token() {
    let home = std::env::temp_dir().join(format!("mf-relay-print-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);

    let env_out = Command::new(env!("CARGO_BIN_EXE_icebow-relay"))
        .args(["--print-address", "relay.example.com"])
        .env("ICEBOW_RELAY_HOME", &home)
        .env("ICEBOW_RELAY_TOKEN", "fixedtoken123456")
        .output()
        .unwrap();
    assert!(env_out.status.success());
    assert_eq!(String::from_utf8_lossy(&env_out.stdout).trim(), "https://fixedtoken123456@relay.example.com");
    assert!(!home.join("token").exists());

    let disk_out = Command::new(env!("CARGO_BIN_EXE_icebow-relay"))
        .args(["--print-address", "relay.example.com"])
        .env("ICEBOW_RELAY_HOME", &home)
        .env_remove("ICEBOW_RELAY_TOKEN")
        .output()
        .unwrap();
    assert!(disk_out.status.success());
    let printed = String::from_utf8_lossy(&disk_out.stdout).trim().to_owned();
    let kept = std::fs::read_to_string(home.join("token")).unwrap();
    assert_eq!(printed, format!("https://{kept}@relay.example.com"));

    let _ = std::fs::remove_dir_all(&home);
}
