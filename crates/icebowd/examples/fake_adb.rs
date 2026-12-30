use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

const DEVICES: &str = "emulator-5554 device product:sdk_gphone64 model:sdk_gphone64 transport_id:1\n";
const WIDTH: u32 = 540;
const HEIGHT: u32 = 1170;

#[derive(Default)]
struct Phone {
    tapped: Option<(u32, u32)>,
    pressed: u32,
    on_its_side: bool,
}

fn heard(stream: &mut TcpStream) -> Option<String> {
    let mut length = [0_u8; 4];
    stream.read_exact(&mut length).ok()?;
    let mut asked = vec![0_u8; usize::from_str_radix(std::str::from_utf8(&length).ok()?, 16).ok()?];
    stream.read_exact(&mut asked).ok()?;
    String::from_utf8(asked).ok()
}

fn color(phone: &Phone, x: u32, y: u32) -> [u8; 3] {
    let near = |(at_x, at_y): (u32, u32)| at_x.abs_diff(x).pow(2) + at_y.abs_diff(y).pow(2) < 28_u32.pow(2);
    if phone.tapped.is_some_and(near) {
        return [230, 60, 70];
    }
    let row = (y.saturating_sub(250)) / 120;
    let inside = (40..WIDTH - 40).contains(&x);
    match y {
        0..60 => [30, 30, 36],
        60..200 => [60, 110, 220],
        250..850 if inside && (y - 250) % 120 < 96 => {
            if phone.pressed % 4 == row {
                [210, 225, 250]
            } else {
                [236, 238, 242]
            }
        }
        960..1060 if inside => [60, 110, 220],
        _ => [250, 250, 252],
    }
}

fn screencap(phone: &Phone) -> Vec<u8> {
    let (width, height) = if phone.on_its_side { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) };
    let mut raw: Vec<u8> = [width, height, 1, 0].iter().flat_map(|word| word.to_le_bytes()).collect();
    for y in 0..height {
        for x in 0..width {
            let [red, green, blue] = color(phone, x, y);
            raw.extend_from_slice(&[red, green, blue, 255]);
        }
    }
    raw
}

fn heard_touch(phone: &mut Phone, command: &str) {
    let numbers: Vec<u32> = command.split_whitespace().filter_map(|word| word.parse().ok()).collect();
    match (command.split_whitespace().nth(1), numbers.as_slice()) {
        (Some("tap"), [x, y]) => {
            phone.tapped = Some((*x, *y));
            phone.pressed += 1;
        }
        (Some("swipe"), [_, _, x, y, _]) => phone.tapped = Some((*x, *y)),
        _ => {}
    }
}

fn answer(mut stream: TcpStream, phone: &Mutex<Phone>) {
    while let Some(service) = heard(&mut stream) {
        if let (Some(command), Some(told)) = (service.strip_prefix("shell:"), std::env::args().nth(2)) {
            let told = std::fs::OpenOptions::new().create(true).append(true).open(told);
            writeln!(told.expect("a file for what the emulator is told"), "{command}").expect("it takes a line");
        }
        let answer = match service.as_str() {
            "host:devices-l" => format!("{:04x}{DEVICES}", DEVICES.len()).into_bytes(),
            "exec:screencap" => screencap(&phone.lock().unwrap()),
            "exec:screencap -p" => b"\x89PNG\r\n\x1a\nand the rest of it".to_vec(),
            turned if turned.contains("put system user_rotation") => {
                let mut phone = phone.lock().unwrap();
                phone.on_its_side = !phone.on_its_side;
                Vec::new()
            }
            named if named.contains("avd_name") => b"Pixel_8_API_35\n".to_vec(),
            shell if shell.starts_with("shell:input") => {
                heard_touch(&mut phone.lock().unwrap(), &shell["shell:".len()..]);
                Vec::new()
            }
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

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|port| port.parse().ok()).unwrap_or(0);
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("a port to listen on");
    println!("{}", listener.local_addr().expect("the port").port());
    let phone = Arc::new(Mutex::new(Phone::default()));
    for stream in listener.incoming().flatten() {
        let phone = phone.clone();
        std::thread::spawn(move || answer(stream, &phone));
    }
}
