//! A browser at the host's page: let in once with an address, known from then on, and turned away
//! once it is removed.

use std::sync::mpsc::Receiver;

use futures_util::{SinkExt, StreamExt};
use icebow_client::{Client, Update};
use icebow_proto::{Call, WebDoor};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{ClientRequestBuilder, Message},
};

use crate::common::{connected, device, home, host_with_agent, scripted_agent, until};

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
