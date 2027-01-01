//! The cards plugins put in a conversation.

use super::*;

#[test]
fn a_card_action_is_checked_against_the_card_as_it_stands() {
    let (folder, mut store) = fresh("card-action");
    let session = begun(&mut store, "Release").id;
    let card = |required| Item::PluginCard {
        plugin: "ops".into(),
        card_id: "release".into(),
        title: "Release".into(),
        subtitle: String::new(),
        body: String::new(),
        blocks: vec![icebow_proto::PluginCardBlock::TextField {
            id: "note".into(),
            label: "Note".into(),
            value: String::new(),
            placeholder: String::new(),
            multiline: false,
            required,
        }],
        tone: icebow_proto::PluginCardTone::Neutral,
        actions: vec![icebow_proto::PluginCardAction {
            id: "send".into(),
            label: "Send".into(),
            primary: true,
            open_canvas: String::new(),
        }],
    };
    let blank = serde_json::json!({ "fields": { "note": "" } });

    store.append_plugin_card(&session, &card(false)).unwrap();
    assert!(store.check_card_action(&session, "ops", "release", "send", &blank).is_ok());

    // The card posted again is the one that counts.
    store.append_plugin_card(&session, &card(true)).unwrap();
    let refused = store.check_card_action(&session, "ops", "release", "send", &blank).unwrap_err();
    assert_eq!(refused.to_string(), "Fill in the required fields first.");
    let old_app = store.check_card_action(&session, "ops", "release", "send", &serde_json::Value::Null);
    assert!(old_app.unwrap_err().to_string().starts_with("Update Icebow"));
    let _ = std::fs::remove_dir_all(&folder);
}
