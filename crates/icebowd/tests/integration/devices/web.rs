//! A browser at the host's page: let in once with an address or the digits of an invitation, known
//! from then on, and turned away once it is removed.

use std::sync::mpsc::Receiver;

use futures_util::{SinkExt, StreamExt};
use icebow_client::{Client, Update};
use icebow_proto::{Call, SessionState, WebDoor};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{ClientRequestBuilder, Message},
};

use crate::common::{Person, connected, device, home, host_with_agent, scripted_agent, sessions_when, until};

struct Browser(WebSocketStream<TcpStream>);

impl Browser {
    /// Opens a WebSocket from the host's own page, and says `who` it is. Gives the answer too.
    async fn open(port: u16, who: Value) -> (Self, Value) {
        let to = format!("127.0.0.1:{port}");
        let asks = ClientRequestBuilder::new(format!("ws://{to}/speak").parse().unwrap())
            .with_header("Origin", format!("http://{to}"));
        let stream = TcpStream::connect(&to).await.unwrap();
        let mut browser = Self(client_async(asks, stream).await.unwrap().0);
        browser.say(who).await;
        let answer = browser.next().await.unwrap();
        (browser, answer)
    }

    async fn say(&mut self, what: Value) {
        self.0.send(Message::text(what.to_string())).await.unwrap();
    }

    /// The next frame, or none once the host hung up.
    async fn next(&mut self) -> Option<Value> {
        loop {
            match self.0.next().await? {
                Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    async fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let frame = self.next().await.expect("the host goes on");
            if wanted(&frame) {
                return frame;
            }
        }
    }

    async fn greet(&mut self) {
        self.say(json!({ "frame": "hello", "lowest": 2, "highest": 2, "build": "web", "features": [] })).await;
        self.until(|frame| frame["frame"] == "hello").await;
    }
}

/// What the host answers a browser that asks for the page or the result at `path`.
async fn fetched(port: u16, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let asks = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(asks.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

/// The key of a new address.
fn invited(client: &Client, updates: &Receiver<Update>) -> String {
    client.ask(Call::OpenWeb {});
    let address = until(updates, |update| match update {
        Update::WebAddress(address) => Some(address.clone()),
        _ => None,
    });
    address.split_once("#key=").unwrap().1.to_owned()
}

#[test]
fn a_browser_is_let_in_once_by_an_address_and_speaks_as_a_device_until_it_is_removed() {
    assert!(!scripted_agent().is_empty());
    let home = home("web");
    let _host = host_with_agent(&home);
    let (client, updates) = device(&home);
    connected(&updates);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    client.ask(Call::SetWeb { web: Some(WebDoor { port, address: String::new() }) });
    let key = invited(&client, &updates);

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let within = std::time::Duration::from_secs(60);
    let mut browser = runtime.block_on(async {
        tokio::time::timeout(within, async {
            let (mut first, answer) = Browser::open(port, json!({ "key": key, "name": "Firefox" })).await;
            assert_eq!(answer["in"], true);
            let secret = answer["secret"].as_str().expect("a new browser is given its secret").to_owned();
            first.greet().await;
            first
                .say(json!({ "frame": "req", "id": 1, "method": "sessions.send", "params": { "text": "Look around", "once": "a" } }))
                .await;
            let begun = first.until(|frame| frame["frame"] == "res" && frame["id"] == 1).await;
            assert!(begun["ok"]["session"].is_string(), "{begun}");
            // Only a screen of the computer itself lets others in.
            first.say(json!({ "frame": "req", "id": 2, "method": "web.open", "params": {} })).await;
            let refused = first.until(|frame| frame["frame"] == "res" && frame["id"] == 2).await;
            assert!(refused["error"].is_string(), "{refused}");

            let (_, again) = Browser::open(port, json!({ "key": key, "name": "Firefox" })).await;
            assert_eq!(again["in"], false, "an address lets one browser in");
            let (_, stranger) = Browser::open(port, json!({ "secret": "nobody" })).await;
            assert_eq!(stranger["in"], false);

            let (mut known, answer) = Browser::open(port, json!({ "secret": secret })).await;
            assert_eq!((&answer["in"], &answer["secret"]), (&json!(true), &Value::Null));
            known.greet().await;
            known
        })
        .await
        .expect("the browser is answered")
    });

    let id = until(&updates, |update| match update {
        Update::Devices(devices) => devices.iter().find(|one| one.name == "Firefox").map(|one| one.id.clone()),
        _ => None,
    });
    // Asked for as it is already, the door stays as it is, and so do those who came through it.
    client.ask(Call::SetWeb { web: Some(WebDoor { port, address: String::new() }) });
    let _ = invited(&client, &updates);
    runtime.block_on(async {
        let asks = json!({ "frame": "req", "id": 3, "method": "devices.list", "params": {} });
        browser.say(asks).await;
        let still = browser.until(|frame| frame["frame"] == "res" && frame["id"] == 3);
        tokio::time::timeout(within, still).await.expect("it is still let in");
    });

    client.ask(Call::RemoveDevice { device: id });
    runtime.block_on(async {
        tokio::time::timeout(within, async { while browser.next().await.is_some() {} })
            .await
            .expect("a browser that is removed is hung up on");
    });
}

#[test]
fn a_browser_reaches_results_with_its_own_pass_until_it_is_removed() {
    let home = home("web-results");
    let _host = host_with_agent(&home);
    let (client, updates) = device(&home);
    connected(&updates);
    client.send("Write notes", &[], None, None);
    let session =
        sessions_when(&updates, |all| all.first().is_some_and(|one| one.state == SessionState::Done))[0].id.clone();
    let handed = home.join("handed").join(&session.0);
    std::fs::create_dir_all(&handed).unwrap();
    let file = handed.join("tide tables.csv");
    std::fs::write(&file, "high,low\n").unwrap();
    client.ask(Call::ReadFile { session, path: file.to_string_lossy().into_owned() });
    let address = until(&updates, |update| match update {
        Update::FileRead { file, from: Some(from), .. } => icebow_client::file_url(from, &file.download),
        _ => None,
    });
    let result = address.split_once("/get/").unwrap().1.to_owned();

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    client.ask(Call::SetWeb { web: Some(WebDoor { port, address: String::new() }) });
    let key = invited(&client, &updates);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let within = std::time::Duration::from_secs(60);
    let asks = |path: String| {
        let answered = async { tokio::time::timeout(within, fetched(port, &path)).await };
        runtime.block_on(answered).expect("the host answers")
    };
    let (_browser, let_in) = runtime.block_on(Browser::open(port, json!({ "key": key, "name": "Firefox" })));
    let pass = let_in["pass"].as_str().expect("a browser is given its pass").to_owned();
    let reached = asks(format!("/results/{pass}/get/{result}"));
    assert!(reached.starts_with("HTTP/1.1 200 ") && reached.ends_with("high,low\n"), "{reached}");
    for path in [format!("/results/{}/get/{result}", "0".repeat(pass.len())), format!("/get/{result}")] {
        let refused = asks(path);
        assert!(!refused.starts_with("HTTP/1.1 200 "), "{refused}");
    }

    let id = until(&updates, |update| match update {
        Update::Devices(devices) => devices.iter().find(|one| one.name == "Firefox").map(|one| one.id.clone()),
        _ => None,
    });
    client.ask(Call::RemoveDevice { device: id.clone() });
    until(&updates, |update| match update {
        Update::Devices(devices) => devices.iter().all(|one| one.id != id).then_some(()),
        _ => None,
    });
    let refused = asks(format!("/results/{pass}/get/{result}"));
    assert!(!refused.starts_with("HTTP/1.1 200 "), "{refused}");
}

#[test]
fn a_browser_is_let_in_by_the_digits_a_phone_would_be_until_three_wrong_ones() {
    let home = home("web-code");
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: std::time::Duration::ZERO,
        agent: Some(scripted_agent()),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (client, updates) = device(&home);
    connected(&updates);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    client.ask(Call::SetWeb { web: Some(WebDoor { port, address: String::new() }) });
    let _ = invited(&client, &updates);
    let digits = || {
        client.ask(Call::Invite {});
        until(&updates, |update| match update {
            Update::Invited(offered) => Some(offered.code.digits().to_owned()),
            _ => None,
        })
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let gives = |code: &str| {
        let asks = Browser::open(port, json!({ "code": code, "name": "Firefox" }));
        let answered = async { tokio::time::timeout(std::time::Duration::from_secs(60), asks).await };
        runtime.block_on(answered).expect("the browser is answered").1
    };
    let other = |code: &str| code.chars().map(|digit| if digit == '0' { '1' } else { '0' }).collect::<String>();

    let code = digits();
    assert_eq!(gives(&other(&code)), json!({ "in": false, "left": 2 }));
    let let_in = gives(&code);
    assert_eq!(let_in["in"], true);
    assert!(let_in["secret"].is_string(), "{let_in}");
    assert_eq!(gives(&code), json!({ "in": false, "left": 0 }), "a code lets one browser in");

    let code = digits();
    for left in [2, 1, 0] {
        assert_eq!(gives(&other(&code)), json!({ "in": false, "left": left }));
    }
    assert_eq!(gives(&code), json!({ "in": false, "left": 0 }));
}
