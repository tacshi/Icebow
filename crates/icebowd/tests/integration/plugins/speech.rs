use icebow_proto::{Bytes, PluginRecognizer, RecognizerState, SpeechNews};

use super::*;
use crate::common::{connected, device, home, host, until};

/// Starts a host wired with the real `icebowd` binary as `tool` so Linux `bwrap --unshare-net`
/// named-server plugins run `icebowd plugin-proxy-forward` rather than the test runner executable.
fn host_with_tool(home: &Path, pace_ms: u64) -> icebowd::Running {
    icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::from_millis(pace_ms),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: Some(icebowd::Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap()
}

const PLUGIN: &str = r#"import { hostCall, serve } from './sdk.mjs';

let heard = 0;

serve({
  'speech.start': ({ language }) => {
    if (language !== 'en') throw new Error(`No ${language} here.`);
  },
  async 'speech.sound'({ dictation, data }) {
    heard += Buffer.from(data, 'base64').length;
    await hostCall('speech.partial', { dictation, text: `${heard} bytes` });
  },
  'speech.finish': () => ({ text: `All ${heard} bytes.` }),
});
"#;

#[test]
fn an_app_dictates_to_the_recognizer_of_a_plugin_and_nothing_else_can() {
    let home = home("plugin-speech");
    configure_plugin_host(&home);
    let running = host(&home, 1);
    let source = home.with_extension("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/sdk.mjs"), source.join("sdk.mjs")).unwrap();
    std::fs::write(source.join("plugin.mjs"), PLUGIN).unwrap();
    let manifest = json!({
        "id": "ears", "name": "Ears", "tier": "subprocess", "inject": ["speech"],
        "runtime": { "command": ["node", "plugin.mjs"] },
        "recognizers": [{ "id": "count", "name": "Counts" }],
    });
    std::fs::write(source.join("icebow-plugin.json"), manifest.to_string()).unwrap();
    let added =
        icebow_client::ask_once(&home, Call::AddPlugin { path: source.to_string_lossy().into_owned() }).unwrap();
    let recognizers: Vec<PluginRecognizer> = serde_json::from_value(added["plugin"]["recognizers"].clone()).unwrap();
    assert_eq!(recognizers.iter().map(|one| one.id.as_str()).collect::<Vec<_>>(), ["count"]);

    let start = |dictation: &str, language: &str| Call::StartSpeech {
        dictation: dictation.into(),
        plugin: "ears".into(),
        recognizer: "count".into(),
        language: language.into(),
    };
    let refused = icebow_client::ask_once(&home, start("1", "en")).unwrap_err().to_string();
    assert!(refused.contains("Only an Icebow app"), "{refused}");

    let (app, heard) = device(&home);
    connected(&heard);
    app.answers_as_app();
    let news = |of: &str| {
        until(&heard, |update| match update {
            Update::Speech { dictation, news } if dictation == of => Some(news.clone()),
            _ => None,
        })
    };
    assert!(app.ask(start("1", "xx")));
    assert_eq!(news("1"), SpeechNews::Failed { why: "No xx here.".into() });

    assert!(app.ask(start("2", "en")));
    for text in ["3200 bytes", "6400 bytes"] {
        assert!(app.ask(Call::SpeechSound { dictation: "2".into(), data: Bytes(vec![1; 3200]) }));
        assert_eq!(news("2"), SpeechNews::Partial { text: text.into() });
    }
    assert!(app.ask(Call::FinishSpeech { dictation: "2".into() }));
    assert_eq!(news("2"), SpeechNews::Final { text: "All 6400 bytes.".into() });

    drop(app);
    drop(running);
    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(&home);
}

/// A stand-in for a speech server, which answers one request by how much sound it was sent.
fn speech_server() -> String {
    use std::io::{BufRead, BufReader, Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut connection = BufReader::new(listener.accept().unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            connection.read_line(&mut head).unwrap();
        }
        let length = head
            .lines()
            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok());
        let mut body = vec![0; length.unwrap()];
        connection.read_exact(&mut body).unwrap();
        let sound = body.iter().filter(|byte| **byte == 7).count();
        let answer = json!({ "text": format!("{} {sound}", head.lines().next().unwrap()) }).to_string();
        write!(connection.get_mut(), "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{answer}", answer.len()).unwrap();
    });
    address
}

/// Waits until the one recognizer of this host is as `wanted`.
fn recognizer_becomes(home: &Path, wanted: fn(&RecognizerState) -> bool) {
    let until = std::time::Instant::now() + SOON;
    loop {
        let listed = icebow_client::ask_once(home, Call::ListPlugins {}).unwrap();
        let plugins: Vec<PluginSummary> = serde_json::from_value(listed["plugins"].clone()).unwrap();
        let state = plugins.into_iter().flat_map(|plugin| plugin.recognizers).next().unwrap().state;
        if wanted(&state) {
            return;
        }
        assert!(std::time::Instant::now() < until, "still {state:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn icebows_soniox_plugin_can_be_used_once_it_has_a_key() {
    let home = home("plugin-soniox");
    configure_plugin_host(&home);
    let running = host_with_tool(&home, 1);
    icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "soniox".into() }).unwrap();
    recognizer_becomes(&home, |state| matches!(state, RecognizerState::Unavailable { why } if why.contains("API key")));
    let key =
        Call::SetPluginSecret { plugin: "soniox".into(), key: "SONIOX_API_KEY".into(), value: Some("made-up".into()) };
    icebow_client::ask_once(&home, key).unwrap();
    recognizer_becomes(&home, |state| *state == RecognizerState::Ready);
    drop(running);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn icebows_speech_server_plugin_dictates_on_the_server_the_person_set() {
    let home = home("plugin-speech-server");
    configure_plugin_host(&home);
    let running = host_with_tool(&home, 1);
    icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "speech-server".into() }).unwrap();
    recognizer_becomes(&home, |state| matches!(state, RecognizerState::Unavailable { why } if why.contains("address")));
    let set =
        Call::SetPluginConfig { plugin: "speech-server".into(), key: "address".into(), value: speech_server().into() };
    icebow_client::ask_once(&home, set).unwrap();
    recognizer_becomes(&home, |state| *state == RecognizerState::Ready);

    let (app, heard) = device(&home);
    connected(&heard);
    app.answers_as_app();
    let dictation = || "1".to_owned();
    assert!(app.ask(Call::StartSpeech {
        dictation: dictation(),
        plugin: "speech-server".into(),
        recognizer: "server".into(),
        language: "en".into(),
    }));
    for _ in 0..10 {
        assert!(app.ask(Call::SpeechSound { dictation: dictation(), data: Bytes(vec![7; 3200]) }));
    }
    assert!(app.ask(Call::FinishSpeech { dictation: dictation() }));
    let news = until(&heard, |update| match update {
        Update::Speech { news, .. } => Some(news.clone()),
        _ => None,
    });
    let SpeechNews::Final { text } = news else { panic!("{news:?}") };
    let (asked, sound) = text.rsplit_once(' ').unwrap();
    assert_eq!(asked, "POST /v1/audio/transcriptions HTTP/1.1");
    assert!(sound.parse::<usize>().unwrap() >= 32_000, "all of it came: {sound}");

    drop(app);
    drop(running);
    let _ = std::fs::remove_dir_all(&home);
}

fn fixed_http_server(body: &'static str) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::{
        io::{Read, Write},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            seen.fetch_add(1, Ordering::SeqCst);
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    (port, hits)
}

#[test]
fn a_named_server_plugin_reaches_its_configured_server_and_cannot_connect_directly() {
    use std::sync::atomic::Ordering;

    let home = home("plugin-named-net");
    configure_plugin_host(&home);
    let running = host_with_tool(&home, 1);
    let source = home.with_extension("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/sdk.mjs"), source.join("sdk.mjs")).unwrap();

    let (allowed_port, allowed_hits) = fixed_http_server("VIA_PROXY");
    let (blocked_port, blocked_hits) = fixed_http_server("UNLISTED");

    std::fs::write(
        source.join("plugin.mjs"),
        r#"import net from 'node:net';
import { serve } from './sdk.mjs';

const directTcp = (port) => new Promise((resolve) => {
  const sock = net.connect({ host: '127.0.0.1', port });
  sock.setTimeout(1500);
  sock.on('connect', () => { sock.destroy(); resolve('CONNECTED'); });
  sock.on('timeout', () => { sock.destroy(); resolve('TIMEOUT'); });
  sock.on('error', (err) => resolve(err.code || err.message || 'ERROR'));
});

serve({
  async call({ params: { allowedPort, blockedPort } }) {
    let proxyAllowed;
    try {
      const r = await fetch(`http://127.0.0.1:${allowedPort}/ok`);
      proxyAllowed = `${r.status}:${await r.text()}`;
    } catch (err) {
      proxyAllowed = `ERR:${err.code || err.message}`;
    }
    let proxyBlocked;
    try {
      const r = await fetch(`http://127.0.0.1:${blockedPort}/nope`);
      proxyBlocked = `STATUS:${r.status}`;
    } catch (err) {
      proxyBlocked = `ERR:${err.code || err.message}`;
    }
    return {
      proxyAllowed,
      proxyBlocked,
      directAllowed: await directTcp(allowedPort),
      directBlocked: await directTcp(blockedPort),
    };
  },
});
"#,
    )
    .unwrap();
    std::fs::write(
        source.join("icebow-plugin.json"),
        json!({
            "id": "named-probe",
            "name": "Named Probe",
            "version": "0.1.0",
            "tier": "subprocess",
            "runtime": { "command": ["node", "plugin.mjs"] },
            "permissions": { "network": ["config:address"], "filesystem": "none" },
            "config": [{
                "key": "address",
                "label": "Address",
                "kind": "string",
                "default_value": format!("http://127.0.0.1:{allowed_port}")
            }]
        })
        .to_string(),
    )
    .unwrap();

    icebow_client::ask_once(&home, Call::AddPlugin { path: source.to_string_lossy().into_owned() }).unwrap();
    let ans = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "named-probe".into(),
            session: None,
            canvas: None,
            call_id: "np1".into(),
            method: "probe".into(),
            params: json!({ "allowedPort": allowed_port, "blockedPort": blocked_port }),
        },
    )
    .unwrap();
    let res = &ans["result"];
    assert_eq!(res["proxyAllowed"], "200:VIA_PROXY", "proxy request to configured server must succeed: {res}");
    assert_ne!(res["proxyBlocked"], "STATUS:200", "proxy request to unlisted server must fail: {res}");
    assert_ne!(res["directAllowed"], "CONNECTED", "direct TCP to configured server must fail inside sandbox: {res}");
    assert_ne!(res["directBlocked"], "CONNECTED", "direct TCP to unlisted server must fail inside sandbox: {res}");
    assert!(allowed_hits.load(Ordering::SeqCst) >= 1, "configured server should have been reached via proxy");
    assert_eq!(blocked_hits.load(Ordering::SeqCst), 0, "unlisted server must never receive a connection");

    drop(running);
    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(&home);
}
