use icebow_proto::{Bytes, PluginRecognizer, RecognizerState, SpeechNews};

use super::*;
use crate::common::{connected, device, home, host, until};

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

#[test]
fn icebows_speech_server_plugin_dictates_on_the_server_the_person_set() {
    let home = home("plugin-speech-server");
    configure_plugin_host(&home);
    let running = host(&home, 1);
    icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "speech-server".into() }).unwrap();
    let becomes = |wanted: fn(&RecognizerState) -> bool| {
        let until = std::time::Instant::now() + SOON;
        loop {
            let listed = icebow_client::ask_once(&home, Call::ListPlugins {}).unwrap();
            let plugins: Vec<PluginSummary> = serde_json::from_value(listed["plugins"].clone()).unwrap();
            let state = plugins.into_iter().flat_map(|plugin| plugin.recognizers).next().unwrap().state;
            if wanted(&state) {
                return;
            }
            assert!(std::time::Instant::now() < until, "still {state:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    becomes(|state| matches!(state, RecognizerState::Unavailable { why } if why.contains("address")));
    let set =
        Call::SetPluginConfig { plugin: "speech-server".into(), key: "address".into(), value: speech_server().into() };
    icebow_client::ask_once(&home, set).unwrap();
    becomes(|state| *state == RecognizerState::Ready);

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
