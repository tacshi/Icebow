use icebow_proto::{AudioPace, AudioState, PluginAudioCommand};

use super::*;
use crate::common::{connected, device, eventually, home, host, until};

const WAV: &[u8] = b"RIFF\x04\0\0\0WAVEfmt ";

const PLUGIN: &str = r#"import fs from 'node:fs';
import path from 'node:path';
import { hostCall, serve } from './sdk.mjs';

serve({
  call({ method, params }) {
    if (method === 'say_much') return hostCall('audio.play', { data: 'A'.repeat(3 * 1024 * 1024) });
    if (method !== 'keep') return hostCall(method, params);
    fs.writeFileSync(path.join(process.env.ICEBOW_PLUGIN_DATA_DIR, params.name), Buffer.from(params.data, 'base64'));
  },
});
"#;

#[test]
fn a_plugin_plays_a_sound_on_the_app_that_is_open_and_hears_how_it_went() {
    let home = home("plugin-audio");
    configure_plugin_host(&home);
    let running = host(&home, 1);
    let source = home.with_extension("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/sdk.mjs"), source.join("sdk.mjs")).unwrap();
    std::fs::write(source.join("plugin.mjs"), PLUGIN).unwrap();
    let manifest = json!({
        "id": "reader", "name": "Reader", "tier": "subprocess", "inject": ["audio"],
        "runtime": { "command": ["node", "plugin.mjs"] },
    });
    std::fs::write(source.join("icebow-plugin.json"), manifest.to_string()).unwrap();
    icebow_client::ask_once(&home, Call::AddPlugin { path: source.to_string_lossy().into_owned() }).unwrap();
    let ask = |method: &str, params: Value| {
        let call = Call::PluginCall {
            plugin: "reader".into(),
            session: None,
            canvas: None,
            call_id: method.into(),
            method: method.into(),
            params,
        };
        icebow_client::ask_once(&home, call).map(|answer| answer["result"].clone())
    };
    let data = icebow_proto::Bytes(WAV.to_vec()).base64();

    let nobody = ask("audio.play", json!({ "data": data })).unwrap_err().to_string();
    assert!(nobody.contains("No Icebow app"), "{nobody}");

    let (app, heard) = device(&home);
    connected(&heard);
    app.answers_as_app();
    let asked = json!({ "data": data, "title": "Reply", "volume": 0.5 });
    let played = eventually(|| ask("audio.play", asked.clone()).ok());
    assert_eq!(played["state"], "waiting", "{played}");
    let play = played["play_id"].as_str().unwrap().to_owned();
    let told = || {
        until(&heard, |update| match update {
            Update::PluginAudio(command) => Some(command.clone()),
            _ => None,
        })
    };
    let PluginAudioCommand::Play { play: of, by, title, from, pace, queue } = told() else {
        panic!("it is told to play")
    };
    assert_eq!(of, play);
    assert_eq!((by.as_str(), title.as_str(), queue), ("Reader", "Reply", false));
    assert_eq!(pace, AudioPace { volume: 0.5, rate: 1.0 });
    assert_eq!(icebow_client::fetch_bytes(&from, 1024).unwrap(), WAV);

    let state = |play: &str| {
        let status = ask("audio.status", json!({})).unwrap();
        let plays = status["plays"].as_array().unwrap().clone();
        plays.into_iter().find(|one| one["play_id"] == play).unwrap()
    };
    let say = |state, error: &str| app.ask(Call::AudioHeard { play: play.clone(), state, error: error.into() });
    assert!(say(AudioState::Playing, ""));
    eventually(|| (state(&play)["state"] == "playing").then_some(()));
    assert!(say(AudioState::Failed, "no speaker"));
    eventually(|| (state(&play)["state"] == "failed").then_some(()));
    assert_eq!(state(&play)["error"], "no speaker");
    assert!(icebow_client::fetch_bytes(&from, 1024).is_err(), "it is not served once it is over");

    ask("keep", json!({ "name": "next.wav", "data": data })).unwrap();
    let asked_at = std::time::Instant::now();
    let long = ask("say_much", json!({})).unwrap_err().to_string();
    assert!(long.contains("larger than the 2 MB"), "{long}");
    assert!(asked_at.elapsed() < std::time::Duration::from_secs(10), "it is told at once");
    let next = ask("audio.play", json!({ "file": "next.wav", "queue": true })).unwrap();
    let next = next["play_id"].as_str().unwrap().to_owned();
    assert!(matches!(told(), PluginAudioCommand::Play { play, queue: true, .. } if play == next));
    icebow_client::ask_once(
        &home,
        Call::SetPluginEnabled { plugin: "reader".into(), enabled: false, local_only: false },
    )
    .unwrap();
    assert_eq!(told(), PluginAudioCommand::Stop { plays: vec![next.clone()] });

    drop(app);
    drop(running);
    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(&home);
}
