use icebow_proto::{Bytes, PluginRecognizer, RecognizerState, SpeechNews};
use tokio::sync::broadcast::Receiver;

use super::*;
use crate::host::shared::Change;

/// Writes down what it hears of, and answers by the recognizer that is asked for.
const PLUGIN: &str = r#"import { hostCall, serve } from './sdk.mjs';

const heard = [];
const put = (what) => {
  heard.push(what);
  return hostCall('storage.set', { key: 'heard', value: heard });
};
let recognizer;
let sound = '';

serve({
  async 'speech.start'({ dictation, recognizer: asked, language }) {
    recognizer = asked;
    sound = '';
    await put(`start ${dictation} ${language}`);
    if (asked === 'broken') throw new Error('No key was given.');
    // Answers, and then takes nothing more.
    if (asked === 'stuck') setTimeout(() => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0), 20);
    if (asked === 'loading') await hostCall('speech.status', { recognizer: asked, state: 'preparing', percent: 41.7 });
  },
  async 'speech.sound'({ dictation, data }) {
    if (recognizer === 'fragile') process.exit(3);
    if (recognizer === 'cut') return hostCall('speech.failed', { dictation, why: 'The connection was lost.' });
    sound += Buffer.from(data, 'base64').toString();
    await hostCall('speech.partial', { dictation, text: sound });
  },
  async 'speech.finish'({ dictation }) {
    await put(`finish ${dictation}`);
    if (recognizer === 'mute') return {};
    return { text: `${sound}!` };
  },
  async 'speech.cancel'({ dictation }) {
    const { wanted } = await hostCall('speech.partial', { dictation, text: 'too late' });
    await put(`cancel ${dictation} ${wanted}`);
  },
});
"#;

const APP: u64 = 7;

struct Listening {
    tmp: PathBuf,
    mgr: Arc<PluginManager>,
    changes: Receiver<Change>,
}

impl Listening {
    /// A host with the plugin above, called `ears`.
    async fn new(name: &str) -> Self {
        allow_unsandboxed_plugins_on_unsupported_os();
        let tmp = std::env::temp_dir().join(format!("icebow-plug-speech-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let source = tmp.join("ears");
        std::fs::create_dir_all(&source).unwrap();
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/sdk.mjs");
        std::fs::copy(sdk, source.join("sdk.mjs")).unwrap();
        std::fs::write(source.join("plugin.mjs"), PLUGIN).unwrap();
        let recognizers: Vec<Value> = ["good", "broken", "fragile", "cut", "mute", "loading", "stuck"]
            .map(|id| json!({ "id": id, "name": format!("The {id} one"), "languages": ["en"] }))
            .into();
        let manifest = json!({
            "id": "ears", "name": "Ears", "tier": "subprocess", "inject": ["speech", "storage"],
            "runtime": { "command": ["node", "plugin.mjs"] }, "recognizers": recognizers,
        });
        std::fs::write(source.join(MANIFEST_FILE), manifest.to_string()).unwrap();
        let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
        mgr.add_from_dir(&source).await.unwrap();
        Self { tmp, mgr, changes: shared.listen() }
    }

    fn start(&self, app: u64, dictation: &str, recognizer: &str) {
        let (plugin, language) = ("ears".into(), "zh-Hans".into());
        let ask = SpeechAsk { dictation: dictation.into(), plugin, recognizer: recognizer.into(), language };
        self.mgr.begin_speech(app, ask);
    }

    fn say(&self, app: u64, dictation: &str, words: &str) -> bool {
        self.mgr.give_speech(app, dictation, SpeechGiven::Sound(Bytes(words.into())))
    }

    fn finish(&self, app: u64, dictation: &str) -> bool {
        self.mgr.give_speech(app, dictation, SpeechGiven::Finish)
    }

    /// The next news, with the app and the dictation it is of.
    async fn news(&mut self) -> (u64, String, SpeechNews) {
        let next = async {
            loop {
                if let Change::Speech { connection, dictation, news } = self.changes.recv().await.unwrap() {
                    return (connection, dictation, news);
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), next).await.expect("there is news")
    }

    /// Why the dictation failed, past all that was heard before.
    async fn failure(&mut self) -> String {
        loop {
            match self.news().await.2 {
                SpeechNews::Partial { .. } => {}
                SpeechNews::Failed { why } => return why,
                other => panic!("{other:?}"),
            }
        }
    }

    fn recognizer(&self, id: &str) -> PluginRecognizer {
        let ears = self.mgr.list().into_iter().find(|one| one.id == "ears").unwrap();
        ears.recognizers.into_iter().find(|one| one.id == id).unwrap()
    }

    /// Waits until the plugin has written down `what`, and gives all it did.
    async fn wrote(&self, what: &str) -> Vec<String> {
        let storage = self.mgr.get_slot("ears").unwrap().storage.clone();
        for _ in 0..200 {
            let all: Vec<String> = serde_json::from_value(storage.get("heard")).unwrap_or_default();
            if all.iter().any(|one| one.starts_with(what)) {
                return all;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never heard `{what}`")
    }

    async fn done(self) {
        self.mgr.shutdown().await;
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

#[tokio::test]
async fn what_an_app_says_reaches_the_recognizer_in_order_and_its_text_comes_back() {
    let mut host = Listening::new("order").await;
    // All of it before the process has begun.
    host.start(APP, "1", "good");
    for word in ["one ", "two ", "three"] {
        assert!(host.say(APP, "1", word));
    }
    assert!(!host.say(8, "1", "not mine") && !host.say(APP, "2", "no such dictation"));
    assert!(host.finish(APP, "1"));
    for text in ["one ", "one two ", "one two three"] {
        assert_eq!(host.news().await, (APP, "1".into(), SpeechNews::Partial { text: text.into() }));
    }
    assert_eq!(host.news().await, (APP, "1".into(), SpeechNews::Final { text: "one two three!".into() }));
    assert!(!host.finish(APP, "1"), "it is over");
    assert_eq!(host.wrote("finish").await, ["start dictation-1 zh-Hans", "finish dictation-1"]);
    host.done().await;
}

#[tokio::test]
async fn a_dictation_that_is_called_off_is_heard_of_no_more() {
    let mut host = Listening::new("off").await;
    host.start(APP, "1", "good");
    host.say(APP, "1", "one");
    host.news().await;
    // Another takes its place.
    host.start(APP, "2", "good");
    host.wrote("cancel dictation-1 false").await;
    host.say(APP, "2", "two");
    assert_eq!(host.news().await, (APP, "2".into(), SpeechNews::Partial { text: "two".into() }));
    host.mgr.cancel_speech(APP, "1");
    assert!(host.say(APP, "2", "!"), "that was the other one");
    host.news().await;
    host.mgr.app_gone(APP);
    host.wrote("cancel dictation-2 false").await;
    assert!(!host.say(APP, "2", "more"));

    host.start(APP, "3", "good");
    host.wrote("start dictation-3").await;
    host.mgr.app_missed(APP);
    assert!(host.failure().await.contains("too slow"));
    host.wrote("cancel dictation-3").await;
    host.done().await;
}

#[tokio::test]
async fn why_a_dictation_failed_is_told() {
    let mut host = Listening::new("failed").await;
    for (recognizer, why) in [
        ("other", "Plugin `ears` has no recognizer `other`."),
        ("broken", "No key was given."),
        ("mute", "Ears answered with no text."),
        ("fragile", "Ears stopped working."),
        ("cut", "The connection was lost."),
    ] {
        host.start(APP, recognizer, recognizer);
        host.say(APP, recognizer, "words");
        // These end by themselves, before the person is done.
        if !matches!(recognizer, "fragile" | "cut") {
            host.finish(APP, recognizer);
        }
        assert_eq!(host.failure().await, why);
        assert!(!host.say(APP, recognizer, "more"));
    }

    for app in 1..=4 {
        host.start(app, "many", "good");
    }
    host.start(5, "many", "good");
    let (app, _, news) = host.news().await;
    assert!(app == 5 && matches!(&news, SpeechNews::Failed { why } if why.contains("4 others")), "{news:?}");
    for app in 2..=4 {
        host.mgr.app_gone(app);
    }

    host.say(1, "many", "words");
    host.news().await;
    host.mgr.set_enabled("ears", false).await.unwrap();
    assert_eq!(host.failure().await, "Ears was turned off or changed.");
    host.start(APP, "disabled", "good");
    assert_eq!(host.failure().await, "Ears is turned off on this computer.");
    host.done().await;
}

#[tokio::test]
async fn a_plugin_that_takes_no_more_of_the_sound_is_given_up_on() {
    let mut host = Listening::new("stuck").await;
    host.start(APP, "1", "stuck");
    host.wrote("start dictation-1").await;
    // A minute of sound may wait, besides the little that is on its way to the process.
    let piece = "x".repeat(8 * 1024);
    let mut said = 0;
    while host.say(APP, "1", &piece) {
        said += 1;
        assert!(said < 1000, "all of it is kept");
        if said % 50 == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert!(said >= 600, "only {said} pieces may wait");
    assert_eq!(host.failure().await, "The speech recognizer could not keep up.");
    host.done().await;
}

#[tokio::test]
async fn one_that_keeps_crashing_as_it_listens_is_given_up_on() {
    let mut host = Listening::new("crashes").await;
    for dictation in 0..5 {
        let dictation = dictation.to_string();
        host.start(APP, &dictation, "fragile");
        host.say(APP, &dictation, "words");
        assert_eq!(host.failure().await, "Ears stopped working.");
    }
    host.start(APP, "more", "good");
    let why = host.failure().await;
    assert!(why.contains("circuit breaker is open"), "{why}");
    host.done().await;
}

#[tokio::test]
async fn a_recognizer_is_shown_as_its_plugin_says_until_that_ends() {
    let mut host = Listening::new("state").await;
    let shown = host.recognizer("loading");
    assert_eq!((shown.name.as_str(), &shown.state), ("The loading one", &RecognizerState::Ready));
    assert_eq!(shown.languages, ["en"]);
    assert_eq!(shown.online, sandbox::sandbox_disabled_by_env(), "it asks for no internet");
    host.start(APP, "1", "loading");
    host.say(APP, "1", "words");
    host.news().await;
    assert_eq!(host.recognizer("loading").state, RecognizerState::Preparing { percent: Some(41) });
    assert_eq!(host.recognizer("good").state, RecognizerState::Ready);
    host.start(APP, "2", "fragile");
    host.say(APP, "2", "words");
    host.failure().await;
    for _ in 0..100 {
        if host.recognizer("loading").state.is_ready() {
            return host.done().await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("what it said is forgotten with its process")
}

#[test]
fn recognizers_are_declared_by_a_program_that_asks_to_hear_speech() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-speech-manifest-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let load = |change: Value| {
        let mut manifest = json!({
            "id": "ears", "name": "Ears", "tier": "subprocess", "inject": ["speech"],
            "runtime": { "command": ["node", "plugin.mjs"] },
            "recognizers": [{ "id": "one", "name": "One" }],
        });
        icebow_proto::merge_json_state(&mut manifest, change);
        std::fs::write(tmp.join(MANIFEST_FILE), manifest.to_string()).unwrap();
        PluginManifest::load(&tmp).map(|manifest| manifest.recognizer_names()).map_err(|why| format!("{why:#}"))
    };
    let many = |count: usize| {
        let all: Vec<Value> = (0..count).map(|at| json!({ "id": format!("r{at}"), "name": "One" })).collect();
        json!({ "recognizers": all })
    };
    assert_eq!(load(json!({})).unwrap(), "One");
    assert!(load(many(8)).is_ok());
    for (change, why) in [
        (json!({ "inject": [] }), "`speech` in `inject`"),
        (json!({ "tier": "declarative", "runtime": null }), "`subprocess` tier"),
        (many(9), "more than 8"),
        (json!({ "recognizers": [{ "id": "one", "name": " " }] }), "invalid recognizer `one`"),
        (json!({ "recognizers": [{ "id": "No!", "name": "One" }] }), "invalid recognizer `No!`"),
        (json!({ "recognizers": [{ "id": "one", "name": "A" }, { "id": "one", "name": "B" }] }), "duplicate"),
    ] {
        let told = load(change).unwrap_err();
        assert!(told.contains(why), "{told}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
