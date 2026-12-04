use super::*;

fn digits_shown(text: &str) -> bool {
    let (first, last) = text.split_once(' ').unwrap_or_default();
    [first, last].iter().all(|half| half.len() == 4 && half.bytes().all(|b| b.is_ascii_digit()))
}

fn wrong(digits: &str) -> String {
    format!("{:08}", (digits.parse::<u32>().unwrap_or_default() + 1) % 100_000_000)
}

#[test]
fn the_hosts_own_screen_adds_a_device_and_removes_it() -> Result<(), String> {
    let bench = Bench::new("devices");
    let _host = linked_host(&bench.home);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    assert_eq!(app.screen().count("text:/^Add a device/")?, 0, "devices are added in Settings, not from the bar");
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^No other devices yet/")?;
    app.press("text:/^Add a device/")?;
    app.wait_for("label:Pairing code, to scan")?;
    app.wait_for("label:/^Pairing code: [0-9]( [0-9]){7}$/")?;
    let digits = |app: &Headless| app.screen().texts().into_iter().find(|text| digits_shown(text)).map(str::to_owned);
    let first = digits(&app).ok_or("no digits were shown")?;
    assert_eq!(app.screen().count("text:/^gannet1:/")?, 0);
    app.press("text:/^New code$/")?;
    app.wait_until("another code", GONE, |screen| {
        screen.texts().into_iter().find(|text| digits_shown(text)).is_some_and(|shown| shown != first)
    })?;
    app.press("text:/^Copy a long code$/")?;
    let code = app.screen().clipboard().unwrap_or_default().to_owned();
    assert!(code.starts_with("gannet1:"), "{code}");
    app.open_with_url(&code)?;
    app.wait_for("text:/^That pairing code is for another device/")?;
    let (phone, _heard) = device(&bench.home.join("phone"), Some(code));
    app.wait_for("text:/^Ada\u{2019}s phone$/")?;
    app.wait_for("text:/^Here now$/")?;
    app.wait_for("text:/^Add a device/")?;
    assert_eq!(app.screen().count("label:Pairing code, to scan")?, 0);
    app.clear("label:Device name")?;
    app.type_text("label:Device name", "The kitchen phone")?;
    app.submit("label:Device name")?;
    app.wait_for("label:Remove The kitchen phone")?;
    drop(phone);
    app.wait_for("text:/^Away$/")?;
    app.press("label:Remove The kitchen phone")?;
    app.wait_for("text:/^No other devices yet/")?;
    Ok(())
}

#[test]
fn a_device_with_no_host_pairs_with_a_code_and_sees_the_hosts_sessions() -> Result<(), String> {
    let bench = Bench::new("pair");
    let _elsewhere = Elsewhere::new();
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let mut app = bench.app(COLUMN);
    app.wait_for("Pair with your computer")?;
    assert_eq!(app.screen().count(LINE)?, 0);
    assert_eq!(app.screen().count("label:New session")?, 0);
    assert_eq!(app.screen().count("text:/^Scan$/")?, 0);
    assert!(!app.screen().enabled("text:/^Pair$/")?);
    app.set_clipboard(Some("https://example.com".into()));
    app.press("text:/^Paste a long code$/")?;
    app.wait_for("text:/^There is no long code to paste/")?;
    let (digits, _) = invited(&own, &heard)?;
    app.type_text("label:Pairing code", &wrong(&digits))?;
    app.wait_for("text:/^That is not the code the computer shows/")?;
    app.type_text("label:Pairing code", &digits)?;
    app.wait_for("Nothing here yet")?;
    app.press("label:Computer tools")?;
    let screens = app.screen().count("text:/^Screen/")?;
    assert_eq!(screens, usize::from(cfg!(target_os = "macos")), "only a Mac shows its screen");
    app.press_key("Escape")?;
    app.wait_for_gone("text:/^Terminal$/", GONE)?;
    let named = gannet_link::machine_name().expect("this machine has a name");
    app.press("label:Settings")?;
    app.press("text:/^Computers$/")?;
    app.wait_for(&format!("text:{named}"))?;
    assert_eq!(app.screen().count("Your host")?, 0);
    app.back()?;
    app.press(CLOSE_SETTINGS)?;
    app.wait_for("label:New session")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    assert_eq!(app.screen().count("label:Devices")?, 0);
    assert!(own.ask(gannet_proto::Call::Devices {}));
    let listed = (0..300).find_map(|_| match heard.recv_timeout(Duration::from_millis(50)) {
        Ok(gannet_client::Update::Devices(devices)) if !devices.is_empty() => Some(devices),
        _ => None,
    });
    let device = listed.ok_or("the host listed no device")?.remove(0).id;
    assert!(own.ask(gannet_proto::Call::RemoveDevice { device }));
    app.wait_for("Pair with your computer")?;
    app.wait_for("label:Pairing code")?;
    assert_eq!(app.screen().count("Look around")?, 0);
    assert_eq!(app.screen().count(LINE)?, 0);
    Ok(())
}

#[test]
fn a_pairing_code_that_opens_the_app_pairs_a_device_with_no_host() -> Result<(), String> {
    let bench = Bench::new("scan");
    let _elsewhere = Elsewhere::new();
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let mut app = bench.app(COLUMN);
    app.wait_for("Pair with your computer")?;
    app.open_with_url(&format!("gannet1:{}", invited(&own, &heard)?.0))?;
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    app.open_with_url(&invited(&own, &heard)?.1)?;
    app.wait_for("text:/^This device already has a host/")?;
    app.wait_for("Look around")?;
    Ok(())
}
