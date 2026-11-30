mod common;

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

use common::{connected, device, home, host, until};
use tern_client::Update;
use tern_proto::{Call, SimulatorId, Spot, System, Touch};

const DEVICES: &str = "emulator-5554 device product:sdk_gphone64 model:sdk_gphone64 transport_id:1\n";

fn heard(stream: &mut TcpStream) -> Option<String> {
    let mut length = [0_u8; 4];
    stream.read_exact(&mut length).ok()?;
    let mut asked = vec![0_u8; usize::from_str_radix(std::str::from_utf8(&length).ok()?, 16).ok()?];
    stream.read_exact(&mut asked).ok()?;
    String::from_utf8(asked).ok()
}

fn screen(width: u32, height: u32) -> Vec<u8> {
    let mut raw: Vec<u8> = [width, height, 1, 0].iter().flat_map(|word| word.to_le_bytes()).collect();
    raw.extend((0..width * height).flat_map(|_| [30, 60, 90, 255]));
    raw
}

fn answer(stream: &mut TcpStream, asked: &Mutex<Vec<String>>) {
    while let Some(service) = heard(stream) {
        asked.lock().unwrap().push(service.clone());
        let answer = match service.as_str() {
            "host:devices-l" => format!("{:04x}{DEVICES}", DEVICES.len()).into_bytes(),
            "exec:screencap" => screen(40, 80),
            named if named.contains("avd_name") => b"Pixel_8_API_35\n".to_vec(),
            shell if shell.starts_with("shell:") => Vec::new(),
            _ => {
                let _ = stream.write_all(b"OKAY");
                continue;
            }
        };
        let _ = stream.write_all(b"OKAY");
        let _ = stream.write_all(&answer);
        return;
    }
}

fn fake_adb() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let kept = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let asked = kept.clone();
            std::thread::spawn(move || answer(&mut stream, &asked));
        }
    });
    (port, asked)
}

#[test]
fn a_running_emulator_is_listed_to_a_device_that_sees_it_and_taps_it() {
    let (port, asked) = fake_adb();
    unsafe { std::env::set_var("ANDROID_ADB_SERVER_PORT", port.to_string()) };
    let home = home("simulators");
    let _host = host(&home, 10);
    let (person, updates) = device(&home);
    connected(&updates);
    let running = until(&updates, |update| match update {
        Update::Simulators(running) if !running.is_empty() => Some(running.clone()),
        _ => None,
    });
    assert_eq!(running.len(), 1);
    assert_eq!((running[0].name.as_str(), running[0].system), ("Pixel 8 API 35", System::Android));
    let simulator = running[0].id.clone();

    assert!(person.ask(Call::LookAtSimulator { simulator: simulator.clone(), width: 20 }));
    let picture = until(&updates, |update| match update {
        Update::SimulatorPicture(picture) => Some(picture.clone()),
        _ => None,
    });
    assert_eq!((picture.simulator.clone(), picture.width, picture.height), (simulator.clone(), 20, 40));

    let tap = Touch::Tap { at: Spot { x: 0.25, y: 0.5 } };
    assert!(person.ask(Call::TouchSimulator { simulator, touch: tap }));
    common::eventually(|| asked.lock().unwrap().iter().any(|asked| asked == "shell:input tap 10 40").then_some(()));

    let gone = SimulatorId("android:emulator-5556".into());
    assert!(person.ask(Call::LookAtSimulator { simulator: gone, width: 20 }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "That simulator is no longer running.");
}
