//! The structured blocks of a plugin's timeline card (`Item::PluginCard`): data a plugin posts and
//! every client draws itself. What the person fills in goes back with the action they press.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{PluginCardAction, PluginCardTone};

const MAX_BLOCKS: usize = 12;
const MAX_LIST_ITEMS: usize = 50;
const MAX_TABLE_COLUMNS: usize = 6;
const MAX_TABLE_ROWS: usize = 50;
const MAX_SELECT_OPTIONS: usize = 50;
const MAX_FIELD_ID_LEN: usize = 64;
/// All of a card's blocks together, as they are written on the wire.
const MAX_BLOCKS_BYTES: usize = 32 * 1024;

/// One block of a card's structured content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginCardBlock {
    List {
        items: Vec<PluginCardListItem>,
    },
    Table {
        columns: Vec<PluginCardColumn>,
        rows: Vec<Vec<String>>,
    },
    TextField {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        value: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        placeholder: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        multiline: bool,
        /// The card's submitting action waits until this is filled in.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        required: bool,
    },
    SelectField {
        id: String,
        label: String,
        options: Vec<PluginCardOption>,
        /// The option chosen to begin with; the first one when this names none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        value: String,
    },
    Toggle {
        id: String,
        label: String,
        #[serde(default)]
        value: bool,
    },
    /// A block a newer host knows and this build does not: it is not drawn.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCardListItem {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    /// Said at the end of the row, such as a state or an amount.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default)]
    pub tone: PluginCardTone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCardColumn {
    pub label: String,
    /// Numbers line up at the end of their column.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub numeric: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCardOption {
    pub value: String,
    pub label: String,
}

impl PluginCardBlock {
    /// The id a field's value is sent back under; `None` for a block that only shows.
    pub fn field_id(&self) -> Option<&str> {
        match self {
            Self::TextField { id, .. } | Self::SelectField { id, .. } | Self::Toggle { id, .. } => Some(id),
            Self::List { .. } | Self::Table { .. } | Self::Unknown => None,
        }
    }

    /// What a field holds, given what the person put in it, if anything: theirs while it still
    /// fits the field, else the one the plugin posted.
    pub fn field_value(&self, typed: Option<Value>) -> Option<Value> {
        match self {
            Self::TextField { value, .. } => {
                Some(typed.filter(Value::is_string).unwrap_or_else(|| Value::from(value.as_str())))
            }
            Self::SelectField { options, value, .. } => {
                let offered = |chosen: &str| options.iter().any(|option| option.value == chosen);
                let typed = typed.filter(|typed| typed.as_str().is_some_and(offered));
                let posted = Some(value.as_str()).filter(|value| offered(value));
                let first = || options.first().map_or("", |option| option.value.as_str());
                Some(typed.unwrap_or_else(|| Value::from(posted.unwrap_or_else(first))))
            }
            Self::Toggle { value, .. } => Some(typed.filter(Value::is_boolean).unwrap_or(Value::Bool(*value))),
            Self::List { .. } | Self::Table { .. } | Self::Unknown => None,
        }
    }

    /// Whether this field must be filled in and is still blank.
    pub fn is_missing(&self, typed: Option<Value>) -> bool {
        matches!(self, Self::TextField { required: true, .. })
            && self.field_value(typed).is_none_or(|value| value.as_str().is_none_or(|text| text.trim().is_empty()))
    }

    /// What a select or toggle holds after a step from `current`: `forward` is the next option,
    /// wrapping, or on; else the one before, or off. `None` for a block that is not turned.
    pub fn turned(&self, current: &Value, forward: bool) -> Option<Value> {
        match self {
            Self::SelectField { options, .. } if !options.is_empty() => {
                let count = options.len();
                let at = options.iter().position(|option| current.as_str() == Some(&option.value)).unwrap_or(0);
                let next = (at + if forward { 1 } else { count - 1 }) % count;
                Some(Value::from(options[next].value.as_str()))
            }
            Self::Toggle { .. } => Some(Value::Bool(forward)),
            Self::SelectField { .. } | Self::TextField { .. } | Self::List { .. } | Self::Table { .. } => None,
            Self::Unknown => None,
        }
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Self::List { items } => {
                if items.len() > MAX_LIST_ITEMS {
                    return Err(format!("a list takes at most {MAX_LIST_ITEMS} items"));
                }
                if items.iter().any(|item| item.title.trim().is_empty()) {
                    return Err("every list item needs a `title`".to_owned());
                }
            }
            Self::Table { columns, rows } => {
                if columns.is_empty() || columns.len() > MAX_TABLE_COLUMNS {
                    return Err(format!("a table takes 1 to {MAX_TABLE_COLUMNS} columns"));
                }
                if rows.len() > MAX_TABLE_ROWS {
                    return Err(format!("a table takes at most {MAX_TABLE_ROWS} rows"));
                }
                if rows.iter().any(|row| row.len() != columns.len()) {
                    return Err("every table row needs one cell per column".to_owned());
                }
            }
            Self::TextField { id, label, .. } | Self::Toggle { id, label, .. } => check_field(id, label)?,
            Self::SelectField { id, label, options, .. } => {
                check_field(id, label)?;
                if options.is_empty() || options.len() > MAX_SELECT_OPTIONS {
                    return Err(format!("a select takes 1 to {MAX_SELECT_OPTIONS} options"));
                }
                let mut seen = HashSet::new();
                if !options.iter().all(|option| !option.value.is_empty() && seen.insert(option.value.as_str())) {
                    return Err("every select option needs its own non-empty `value`".to_owned());
                }
            }
            Self::Unknown => return Err("unknown block `type`".to_owned()),
        }
        Ok(())
    }
}

fn check_field(id: &str, label: &str) -> Result<(), String> {
    if id.trim().is_empty() || id.len() > MAX_FIELD_ID_LEN {
        return Err(format!("a field needs an `id` of 1 to {MAX_FIELD_ID_LEN} characters"));
    }
    if label.trim().is_empty() {
        return Err("a field needs a `label`".to_owned());
    }
    Ok(())
}

/// Reads the `blocks` a plugin posted, refusing the whole card when one of them cannot be drawn
/// as written.
pub fn parse_card_blocks(posted: &Value) -> Result<Vec<PluginCardBlock>, String> {
    if posted.is_null() {
        return Ok(Vec::new());
    }
    if posted.to_string().len() > MAX_BLOCKS_BYTES {
        return Err(format!("`blocks` is larger than {} KB", MAX_BLOCKS_BYTES / 1024));
    }
    let blocks = Vec::<PluginCardBlock>::deserialize(posted).map_err(|error| format!("`blocks`: {error}"))?;
    if blocks.len() > MAX_BLOCKS {
        return Err(format!("a card takes at most {MAX_BLOCKS} blocks"));
    }
    let mut ids = HashSet::new();
    for block in &blocks {
        block.check()?;
        if block.field_id().is_some_and(|id| !ids.insert(id)) {
            return Err("two fields have the same `id`".to_owned());
        }
    }
    Ok(blocks)
}

/// The action that submits a card's fields: the one marked `primary`, else the first.
pub fn submitting_action(actions: &[PluginCardAction]) -> Option<&PluginCardAction> {
    actions.iter().find(|action| action.primary).or_else(|| actions.first())
}

/// Whether the host takes a pressed action: the one submitting a card with fields comes with every
/// field filled as the card asks, so that its plugin never gets half a form. An app too old to
/// draw the fields sends none.
pub fn check_card_action(
    blocks: &[PluginCardBlock],
    actions: &[PluginCardAction],
    action_id: &str,
    payload: &Value,
) -> Result<(), String> {
    let submits = submitting_action(actions).is_some_and(|action| action.id == action_id);
    for block in blocks.iter().filter(|_| submits) {
        let Some(id) = block.field_id() else { continue };
        let Some(values) = payload["fields"].as_object() else {
            return Err("Update Icebow on this device to fill in this card.".to_owned());
        };
        let sent = values.get(id).filter(|sent| block.field_value(Some((*sent).clone())).as_ref() == Some(*sent));
        let Some(sent) = sent else {
            return Err("This card has changed. Check it and send again.".to_owned());
        };
        if block.is_missing(Some(sent.clone())) {
            return Err("Fill in the required fields first.".to_owned());
        }
    }
    Ok(())
}

/// What goes back with a pressed action: `{"fields": {id: value}}`, or `null` for a card that
/// asks for nothing.
pub fn card_payload(blocks: &[PluginCardBlock], typed: impl Fn(&str) -> Option<Value>) -> Value {
    let fields: Map<String, Value> = blocks
        .iter()
        .filter_map(|block| {
            let id = block.field_id()?;
            Some((id.to_owned(), block.field_value(typed(id))?))
        })
        .collect();
    if fields.is_empty() { Value::Null } else { json!({ "fields": fields }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posted_blocks_are_read_and_those_that_cannot_be_drawn_are_refused() {
        let posted = json!([
            { "type": "list", "items": [{ "title": "Build", "detail": "Passed", "tone": "success" }] },
            { "type": "table", "columns": [{ "label": "File" }, { "label": "KB", "numeric": true }], "rows": [["a", "1"]] },
            { "type": "text_field", "id": "note", "label": "Note", "required": true },
            { "type": "select_field", "id": "env", "label": "Where", "options": [{ "value": "qa", "label": "QA" }] },
            { "type": "toggle", "id": "tell", "label": "Tell the team", "value": true },
        ]);
        assert_eq!(parse_card_blocks(&posted).unwrap().len(), 5);
        assert_eq!(parse_card_blocks(&Value::Null).unwrap(), []);

        let refused = [
            json!([{ "type": "chart" }]),
            json!([{ "type": "table", "columns": [{ "label": "A" }], "rows": [["1", "2"]] }]),
            json!([{ "type": "toggle", "id": "a", "label": "A" }, { "type": "toggle", "id": "a", "label": "B" }]),
            json!([{ "type": "select_field", "id": "env", "label": "Where", "options": [] }]),
            json!([{ "type": "list", "items": [{ "title": "x".repeat(MAX_BLOCKS_BYTES) }] }]),
        ];
        for posted in refused {
            assert!(parse_card_blocks(&posted).is_err(), "{posted}");
        }
    }

    #[test]
    fn what_was_typed_is_sent_back_and_a_required_field_is_missing_until_filled() {
        let blocks = parse_card_blocks(&json!([
            { "type": "text_field", "id": "note", "label": "Note", "required": true },
            { "type": "select_field", "id": "env", "label": "Where", "value": "prod",
              "options": [{ "value": "qa", "label": "QA" }, { "value": "prod", "label": "Production" }] },
            { "type": "toggle", "id": "tell", "label": "Tell the team" },
        ]))
        .unwrap();

        assert!(blocks[0].is_missing(None));
        assert!(blocks[0].is_missing(Some(json!("  "))));
        assert!(!blocks[0].is_missing(Some(json!("ship it"))));

        let untouched = card_payload(&blocks, |_| None);
        assert_eq!(untouched, json!({ "fields": { "note": "", "env": "prod", "tell": false } }));

        // A choice the plugin no longer offers gives way to the one it posted.
        let typed = |id: &str| match id {
            "note" => Some(json!("ship it")),
            "env" => Some(json!("gone")),
            _ => Some(json!(true)),
        };
        assert_eq!(
            card_payload(&blocks, typed),
            json!({ "fields": { "note": "ship it", "env": "prod", "tell": true } })
        );

        assert_eq!(card_payload(&[PluginCardBlock::List { items: Vec::new() }], |_| None), Value::Null);
    }

    #[test]
    fn the_submitting_action_is_taken_only_with_every_field_filled_as_asked() {
        let blocks = parse_card_blocks(&json!([
            { "type": "text_field", "id": "note", "label": "Note", "required": true },
            { "type": "select_field", "id": "env", "label": "Where",
              "options": [{ "value": "qa", "label": "QA" }, { "value": "prod", "label": "Production" }] },
        ]))
        .unwrap();
        let action = |id: &str, primary| PluginCardAction {
            id: id.to_owned(),
            label: id.to_owned(),
            primary,
            open_canvas: String::new(),
        };
        let actions = [action("cancel", false), action("send", true)];
        let taken = |id: &str, payload: Value| check_card_action(&blocks, &actions, id, &payload).is_ok();

        assert!(taken("send", json!({ "fields": { "note": "ship it", "env": "prod" } })));
        assert!(!taken("send", Value::Null), "an app that draws no fields");
        assert!(!taken("send", json!({ "fields": { "note": " ", "env": "prod" } })), "a blank required field");
        assert!(!taken("send", json!({ "fields": { "note": "ship it", "env": "gone" } })), "a choice not offered");
        assert!(!taken("send", json!({ "fields": { "note": "ship it" } })), "a field left out");
        assert!(taken("cancel", Value::Null), "other actions do not wait");

        assert_eq!(blocks[1].turned(&json!("prod"), true), Some(json!("qa")));
        assert_eq!(blocks[1].turned(&json!("qa"), false), Some(json!("prod")));
        assert_eq!(blocks[0].turned(&json!(""), true), None);
    }

    #[test]
    fn a_block_from_a_newer_host_is_read_as_unknown() {
        let block: PluginCardBlock = serde_json::from_value(json!({ "type": "chart", "points": [1, 2] })).unwrap();
        assert_eq!(block, PluginCardBlock::Unknown);
    }
}
