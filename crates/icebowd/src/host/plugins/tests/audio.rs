use icebow_proto::{AudioPace, Bytes, PluginAudioCommand};

use super::*;
use crate::{host::shared::Change, router};

const WAV: &[u8] = b"RIFF\x04\0\0\0WAVEfmt ";

fn ask(ctx: &HostContext, method: &str, params: Value) -> Result<Value, String> {
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let answer = super::super::subprocess::handle_host_request(ctx, &request).unwrap();
    match answer.get("error") {
        Some(error) => Err(error["message"].as_str().unwrap().to_owned()),
        None => Ok(answer["result"].clone()),
    }
}

#[tokio::test]
async fn a_plugin_with_the_audio_capability_plays_what_it_holds_and_is_stopped_with_it() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-audio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let bridge = Arc::new(FakeBridge::default());
    let (mgr, shared) = open_manager(&tmp, bridge.clone());
    for (id, inject) in [("quiet", "[]"), ("reader", r#"["audio"]"#)] {
        let source = tmp.join(id);
        std::fs::create_dir_all(&source).unwrap();
        let manifest = format!(r#"{{ "id": "{id}", "name": "The {id}", "tier": "declarative", "inject": {inject} }}"#);
        std::fs::write(source.join(MANIFEST_FILE), manifest).unwrap();
        mgr.add_from_dir(&source).await.unwrap();
    }
    let ctx_of = |id: &str| {
        let slot = mgr.slots.read().unwrap().get(id).unwrap().clone();
        slot.build_host_context(&mgr.bridge, &mgr.triggers)
    };
    let data = Bytes(WAV.to_vec()).base64();
    assert!(ask(&ctx_of("quiet"), "audio.play", json!({ "data": data })).unwrap_err().contains("audio"));

    let ctx = ctx_of("reader");
    let folder = ctx.storage.dir();
    std::fs::create_dir_all(folder.join("said")).unwrap();
    std::fs::write(folder.join("said/one.wav"), WAV).unwrap();
    std::fs::write(folder.join("notes.txt"), "no sound").unwrap();
    std::fs::write(tmp.join("outside.wav"), WAV).unwrap();

    let mut changes = shared.listen();
    let mut told = || match changes.try_recv() {
        Ok(Change::PluginAudio { connection: 7, command }) => Some(command),
        _ => None,
    };
    let served = |from: &str| from.split_once("/get/").unwrap().1.to_owned();

    let played = ask(&ctx, "audio.play", json!({ "data": data, "session": "w-1", "title": " Reply\n", "rate": 9.0 }));
    assert_eq!(played.unwrap(), json!({ "play_id": "play-1", "device": "Phone", "state": "waiting" }));
    assert_eq!(*bridge.speaker_for.lock().unwrap(), (Some(SessionId("w-1".into())), String::new()));
    let Some(PluginAudioCommand::Play { play, by, title, from, pace, queue }) = told() else { panic!("it plays") };
    assert_eq!((play.as_str(), by.as_str(), title.as_str(), queue), ("play-1", "The reader", "Reply", false));
    assert_eq!(pace, AudioPace { volume: 1.0, rate: 2.0 });
    assert_eq!(router::handed(&served(&from)).await.status(), "200 OK");

    ask(&ctx, "audio.play", json!({ "file": "said/one.wav", "device": "Phone", "queue": true })).unwrap();
    assert_eq!(*bridge.speaker_for.lock().unwrap(), (None, "Phone".to_owned()));
    assert!(matches!(told(), Some(PluginAudioCommand::Play { play, queue: true, .. }) if play == "play-2"));

    let outside = tmp.join("outside.wav").to_string_lossy().into_owned();
    for (params, why) in [
        (json!({}), "either"),
        (json!({ "data": data, "file": "said/one.wav" }), "either"),
        (json!({ "data": "%%" }), "base64"),
        (json!({ "file": "notes.txt" }), "MP3"),
        (json!({ "file": "said" }), "no file"),
        (json!({ "file": "gone.wav" }), "could not find"),
        (json!({ "file": "../../outside.wav" }), "inside"),
        (json!({ "file": outside }), "inside"),
    ] {
        let error = ask(&ctx, "audio.play", params.clone()).unwrap_err();
        assert!(error.contains(why), "{params}: {error}");
    }
    assert_eq!(told(), None, "nothing wrong was played");

    assert_eq!(ask(&ctx, "audio.stop", json!({ "play_id": "play-1" })).unwrap(), json!({ "stopped": 1 }));
    assert_eq!(told(), Some(PluginAudioCommand::Stop { plays: vec!["play-1".into()] }));
    assert_eq!(router::handed(&served(&from)).await.status(), "404 Not Found", "it is over");
    assert!(mgr.sound_heard(7, "play-2", AudioState::Playing, ""));
    let status = ask(&ctx, "audio.status", json!({})).unwrap();
    let states: Vec<&Value> = status["plays"].as_array().unwrap().iter().map(|one| &one["state"]).collect();
    assert_eq!(states, ["stopped", "playing"]);
    mgr.set_enabled("reader", false).await.unwrap();
    assert_eq!(told(), Some(PluginAudioCommand::Stop { plays: vec!["play-2".into()] }));
    // Its process may still ask while it is ended.
    assert!(ask(&ctx, "audio.play", json!({ "data": data })).unwrap_err().contains("being stopped"));
    assert!(matches!(told(), Some(PluginAudioCommand::Play { play, .. }) if play == "play-3"));
    assert_eq!(told(), Some(PluginAudioCommand::Stop { plays: vec!["play-3".into()] }));

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
