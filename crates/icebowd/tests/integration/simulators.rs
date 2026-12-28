use crate::common;

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

use common::{connected, device, home, host, until};
use icebow_client::Update;
use icebow_proto::{Call, SimulatorId, Spot, System, Touch};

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
    let home = home("simulators");
    let mut overrides = icebowd::HostOverrides::new();
    overrides.isolate_process_proxy = true;
    overrides.no_node_download = true;
    overrides.adb_server_port = Some(port);
    icebowd::set_host_overrides(&home, overrides);
    let _host = host(&home, 10);
    let (person, updates) = device(&home);
    connected(&updates);
    let emulator = until(&updates, |update| match update {
        Update::Simulators(running) => running.iter().find(|running| running.system == System::Android).cloned(),
        _ => None,
    });
    assert_eq!(emulator.name, "Pixel 8 API 35");
    let simulator = emulator.id.clone();

    assert!(person.ask(Call::LookAtSimulator { simulator: simulator.clone(), width: 20 }));
    let picture = until(&updates, |update| match update {
        Update::SimulatorPicture(picture) => Some(picture.clone()),
        _ => None,
    });
    assert_eq!((picture.simulator.clone(), picture.width, picture.height), (simulator.clone(), 20, 40));

    let tap = Touch::Tap { at: Spot { x: 0.25, y: 0.5 } };
    assert!(person.ask(Call::TouchSimulator { simulator: simulator.clone(), touch: tap }));
    common::eventually(|| asked.lock().unwrap().iter().any(|asked| asked == "shell:input tap 10 40").then_some(()));

    let hold = Touch::Hold { at: Spot { x: 0.5, y: 0.25 }, duration_ms: 900 };
    assert!(person.ask(Call::TouchSimulator { simulator: simulator.clone(), touch: hold }));
    common::eventually(|| {
        asked.lock().unwrap().iter().any(|asked| asked == "shell:input swipe 20 20 20 20 900").then_some(())
    });

    let drag = Touch::Drag { from: Spot { x: 0.25, y: 0.5 }, to: Spot { x: 0.75, y: 0.25 }, hold_ms: 600 };
    assert!(person.ask(Call::TouchSimulator { simulator, touch: drag }));
    common::eventually(|| {
        asked.lock().unwrap().iter().any(|asked| asked == "shell:input draganddrop 10 40 29 20 600").then_some(())
    });

    let gone = SimulatorId("android:emulator-5556".into());
    assert!(person.ask(Call::LookAtSimulator { simulator: gone, width: 20 }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "That simulator is no longer running.");
}
