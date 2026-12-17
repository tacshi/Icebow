//! What an agent asks the person as a form, as Claude asks with its AskUserQuestion tool and Codex
//! with its questions: each field a question to answer by picking one option or several, or in the
//! person's own words. The answers go back into the form, each in the field and the shape the
//! agent asked for.

use std::fmt;

use icebow_proto::{Choice, ChoiceKind, OptionChoice, Question, QuestionAnswer, Request};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{Map, Value, json};

/// The choice that skips a multi-question form: the agent hears that the person did not answer.
pub(super) const SKIP: &str = "skip";
/// The choice that accepts a confirmation or URL-mode elicitation.
pub(super) const ACCEPT: &str = "accept";
/// The choice that declines a confirmation or URL-mode elicitation.
pub(super) const DECLINE: &str = "decline";

/// A form's fields in the order the agent wrote them, which `Value` does not keep.
#[derive(Default)]
struct Fields(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Each;
        impl<'de> Visitor<'de> for Each {
            type Value = Fields;

            fn expecting(&self, said: &mut fmt::Formatter) -> fmt::Result {
                said.write_str("the fields of a form")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Fields, M::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }
        from.deserialize_map(Each)
    }
}

#[derive(Default, Deserialize)]
struct Schema {
    #[serde(default)]
    required: Vec<String>,
    #[serde(default)]
    properties: Fields,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    tool_call_id: Option<String>,
    #[serde(default)]
    elicitation_id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    requested_schema: Schema,
}

#[derive(Deserialize)]
struct Message {
    params: Asked,
}

/// How a field's answer is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    One,
    Many,
    Words,
    Number,
    Whole,
    YesNo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    key: String,
    kind: Kind,
    /// The field that holds the person's own words for this one, beside or instead of a pick.
    own: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FormKind {
    Fields { fields: Vec<Field>, required: Vec<String> },
    Confirm,
    Url { elicitation_id: Option<String> },
}

/// How the answers to an elicitation (form, confirmation, or URL-mode OAuth) go back into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Form {
    kind: FormKind,
}

fn safe_elicitation_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    (!host.is_empty()).then(|| trimmed.to_owned())
}

fn url_display_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().map(str::trim).filter(|h| !h.is_empty())?;
    Some(host.to_owned())
}

/// The question whose answer the field `key` holds the person's own words for, beside or instead of
/// a pick: Claude and Codex mark it, and Claude and Antigravity name it after the question, as
/// `question_0_custom` and `q1_other`.
fn owner_of(key: &str, field: &Value, keys: &[&str]) -> Option<String> {
    let meta = &field["_meta"];
    let marked = meta["jetbrains"]["air"]["customAnswer"]["questionId"]
        .as_str()
        .or_else(|| meta["_askUserQuestionCustomAnswer"]["questionId"].as_str())
        .or_else(|| meta["codex"]["questionId"].as_str());
    let named = ["_custom", "_other"].iter().find_map(|end| key.strip_suffix(end)).filter(|owner| keys.contains(owner));
    marked.or(named).map(str::to_owned)
}

fn text(value: &Value) -> String {
    value.as_str().map(str::trim).unwrap_or_default().to_owned()
}

const RECOMMENDED: &str = "(Recommended)";

/// An option's name with the "(Recommended)" an agent writes into it at its end, where Claude
/// writes it; Antigravity writes it first.
fn recommended(name: String) -> String {
    match name.strip_prefix(RECOMMENDED).map(str::trim) {
        Some(bare) if !bare.is_empty() => format!("{bare} {RECOMMENDED}"),
        _ => name,
    }
}

fn offered(option: &Value) -> Option<OptionChoice> {
    let value = match &option["const"] {
        Value::String(value) => value.clone(),
        Value::Null => return None,
        other => other.to_string(),
    };
    let name = Some(text(&option["title"])).filter(|name| !name.is_empty()).unwrap_or_else(|| value.clone());
    Some(OptionChoice { value, name: recommended(name), about: text(&option["description"]) })
}

fn listed(values: &Value, names: &Value) -> Vec<OptionChoice> {
    let names = names.as_array().map(Vec::as_slice).unwrap_or_default();
    let each = values.as_array().map(Vec::as_slice).unwrap_or_default().iter().enumerate();
    each.filter_map(|(at, value)| {
        let value = value.as_str()?.to_owned();
        let name = names.get(at).map(text).filter(|name| !name.is_empty()).unwrap_or_else(|| value.clone());
        Some(OptionChoice { value, name, about: String::new() })
    })
    .collect()
}

/// What can be picked for a field, and how its answer is written; none for a field Icebow cannot
/// show.
fn kind_of(field: &Value) -> Option<(Kind, Vec<OptionChoice>)> {
    let options = |list: &Value| list.as_array().map(|all| all.iter().filter_map(offered).collect::<Vec<_>>());
    match field["type"].as_str()? {
        "string" => match (options(&field["oneOf"]), options(&field["anyOf"])) {
            (Some(one), _) | (None, Some(one)) if !one.is_empty() => Some((Kind::One, one)),
            _ if field["enum"].is_array() => Some((Kind::One, listed(&field["enum"], &field["enumNames"]))),
            _ => Some((Kind::Words, Vec::new())),
        },
        "array" => {
            let items = &field["items"];
            let many = options(&items["anyOf"]).or_else(|| options(&items["oneOf"])).filter(|all| !all.is_empty());
            let many = many.unwrap_or_else(|| listed(&items["enum"], &items["enumNames"]));
            (!many.is_empty()).then_some((Kind::Many, many))
        }
        "boolean" => {
            let choice =
                |value: &str, name: &str| OptionChoice { value: value.into(), name: name.into(), about: String::new() };
            Some((Kind::YesNo, vec![choice("true", "Yes"), choice("false", "No")]))
        }
        "number" => Some((Kind::Number, Vec::new())),
        "integer" => Some((Kind::Whole, Vec::new())),
        _ => None,
    }
}

/// What a field asks, and the word or two that names it: the longer of its title and its
/// description asks, as Claude and Codex put them either way round.
fn wording(field: &Value) -> (String, String) {
    let (title, about) = (text(&field["title"]), text(&field["description"]));
    match (title.is_empty(), about.is_empty()) {
        (false, false) if about.chars().count() >= title.chars().count() => (about, title),
        (false, false) => (title, about),
        (false, true) => (title, String::new()),
        _ => (about, String::new()),
    }
}

/// Whether a field's words only name what it asks, as a short header does, rather than ask it.
fn names_only(words: &str) -> bool {
    !words.ends_with('?') && words.chars().count() <= 24
}

/// The questions, confirmation, or URL sign-in prompt `line` asks with, as a request of the person,
/// and how its answers go back; none when unsupported or unrenderable.
pub(super) fn asked(line: &str, nth: u32) -> Option<(Request, Form)> {
    let Message { params: asked } = serde_json::from_str(line).ok()?;
    let mode = asked.mode.as_deref();
    if mode == Some("url") {
        let url = safe_elicitation_url(asked.url.as_deref()?)?;
        let message = asked.message.trim().to_owned();
        let title = if message.is_empty() { "Sign in to continue".to_owned() } else { message };
        let what = url_display_host(&url);
        let id = asked
            .tool_call_id
            .or_else(|| asked.elicitation_id.clone())
            .unwrap_or_else(|| format!("q{nth}"));
        let request = Request {
            id,
            title,
            what,
            choices: vec![
                Choice { id: ACCEPT.to_owned(), name: "Continue".to_owned(), kind: ChoiceKind::AllowOnce },
                Choice { id: DECLINE.to_owned(), name: "Decline".to_owned(), kind: ChoiceKind::RejectOnce },
            ],
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: Some(url),
        };
        return Some((request, Form { kind: FormKind::Url { elicitation_id: asked.elicitation_id } }));
    }
    if mode.is_some_and(|mode| !matches!(mode, "form" | "openai/form")) {
        return None;
    }
    let fields = &asked.requested_schema.properties.0;
    let keys: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
    if asked.requested_schema.required.iter().any(|key| !keys.contains(&key.as_str())) {
        return None;
    }
    if fields.is_empty() {
        let message = asked.message.trim().to_owned();
        if message.is_empty() {
            return None;
        }
        let id = asked
            .tool_call_id
            .or_else(|| asked.elicitation_id.clone())
            .unwrap_or_else(|| format!("q{nth}"));
        let request = Request {
            id,
            title: message,
            what: None,
            choices: vec![
                Choice { id: ACCEPT.to_owned(), name: "Approve".to_owned(), kind: ChoiceKind::AllowOnce },
                Choice { id: DECLINE.to_owned(), name: "Decline".to_owned(), kind: ChoiceKind::RejectOnce },
            ],
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        };
        return Some((request, Form { kind: FormKind::Confirm }));
    }
    let owners: Vec<Option<String>> = fields.iter().map(|(key, field)| owner_of(key, field, &keys)).collect();
    let mut questions = Vec::new();
    let mut form = Vec::new();
    for ((key, field), owner) in fields.iter().zip(&owners) {
        if !asked.requested_schema.required.contains(key) && owner.as_deref().is_some_and(|owner| keys.contains(&owner))
        {
            continue;
        }
        let required = asked.requested_schema.required.contains(key);
        let Some((kind, options)) = kind_of(field) else {
            if required {
                return None;
            }
            continue;
        };
        let own = fields.iter().zip(&owners).find(|((other, _), owner)| {
            owner.as_deref() == Some(key.as_str()) && !asked.requested_schema.required.contains(other)
        });
        let own = own.map(|((own, _), _)| own.clone()).filter(|_| matches!(kind, Kind::One | Kind::Many));
        let (text, header) = wording(field);
        questions.push(Question {
            id: key.clone(),
            text,
            header,
            options,
            many: kind == Kind::Many,
            own: own.is_some(),
            required,
            numeric: match kind {
                Kind::Whole => Some(icebow_proto::Numeric::Integer),
                Kind::Number => Some(icebow_proto::Numeric::Number),
                _ => None,
            },
        });
        form.push(Field { key: key.clone(), kind, own });
    }
    if questions.is_empty() {
        return None;
    }
    let message = asked.message.trim().to_owned();
    // A form of one question may ask it in its message, its field's title only naming it, as Claude
    // does; a field whose title is itself the question, as Antigravity's, asks it whatever the
    // message says.
    if let [only] = questions.as_mut_slice()
        && !message.is_empty()
        && only.text != message
        && only.header.is_empty()
        && names_only(&only.text)
    {
        only.header = std::mem::replace(&mut only.text, message.clone());
    }
    for question in questions.iter_mut().filter(|question| question.text.is_empty()) {
        question.text.clone_from(&question.id);
    }
    let title = match questions.as_slice() {
        [only] => only.text.clone(),
        _ if !message.is_empty() => message,
        several => format!("It asks you {} things.", several.len()),
    };
    let skip = Choice { id: SKIP.to_owned(), name: "Skip".to_owned(), kind: ChoiceKind::RejectOnce };
    let request = Request {
        id: asked.tool_call_id.unwrap_or_else(|| format!("q{nth}")),
        title,
        what: None,
        choices: vec![skip],
        plan: None,
        questions,
        details: Vec::new(),
        errand: None,
        url: None,
    };
    Some((request, Form { kind: FormKind::Fields { fields: form, required: asked.requested_schema.required } }))
}

impl Form {
    pub(super) fn is_accept_choice(&self, choice: &str) -> bool {
        matches!(self.kind, FormKind::Confirm | FormKind::Url { .. }) && choice == ACCEPT
    }

    pub(super) fn elicitation_id(&self) -> Option<&str> {
        match &self.kind {
            FormKind::Url { elicitation_id } => elicitation_id.as_deref(),
            FormKind::Fields { .. } | FormKind::Confirm => None,
        }
    }

    /// What the agent hears when the person picks a button choice on an elicitation card.
    pub(super) fn chose(&self, choice: &str) -> Value {
        if choice == ACCEPT {
            return match self.kind {
                FormKind::Confirm => json!({ "action": "accept", "content": {} }),
                FormKind::Url { .. } => json!({ "action": "accept" }),
                FormKind::Fields { .. } => json!({ "action": "decline" }),
            };
        }
        json!({ "action": "decline" })
    }

    /// The form filled in with `answers`, as the agent reads it: each pick in its field, and the
    /// person's own words in the field beside it.
    pub(super) fn filled(&self, answers: &[QuestionAnswer]) -> Option<Value> {
        let FormKind::Fields { fields, required } = &self.kind else {
            return None;
        };
        let mut content = Map::new();
        for field in fields {
            let Some(answer) = answers.iter().find(|answer| answer.question == field.key) else { continue };
            let written = answer.written.trim();
            let picked: Vec<&str> = answer.picked.iter().map(String::as_str).filter(|pick| !pick.is_empty()).collect();
            let value = match field.kind {
                Kind::One => picked.first().map(|pick| json!(pick)),
                Kind::Many => (!picked.is_empty()).then(|| json!(picked)),
                Kind::Words => (!written.is_empty()).then(|| json!(written)),
                Kind::Number => written.parse::<f64>().ok().filter(|n| n.is_finite()).map(|number| json!(number)),
                Kind::Whole => written.parse::<i64>().ok().map(|number| json!(number)),
                Kind::YesNo => picked.first().map(|pick| json!(*pick == "true")),
            };
            if !written.is_empty() && matches!(field.kind, Kind::Number | Kind::Whole) && value.is_none() {
                return None;
            }
            if let Some(value) = value {
                content.insert(field.key.clone(), value);
            }
            if let Some(own) = field.own.as_ref().filter(|_| !written.is_empty()) {
                content.insert(own.clone(), json!(written));
            }
        }
        required
            .iter()
            .all(|key| content.contains_key(key))
            .then(|| json!({ "action": "accept", "content": content }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asked_with(params: Value) -> Option<(Request, Form)> {
        let line = json!({ "jsonrpc": "2.0", "id": 7, "method": "elicitation/create", "params": params }).to_string();
        asked(&line, 1)
    }

    fn picks(question: &Question) -> Vec<(&str, &str)> {
        question.options.iter().map(|option| (option.value.as_str(), option.name.as_str())).collect()
    }

    #[test]
    fn claudes_questions_are_asked_in_order_each_with_its_own_words_and_answered_in_its_shape() {
        let air = |question: &str| json!({ "jetbrains": { "air": { "customAnswer": { "questionId": question, "isCustomAnswer": true } } } });
        let line = r#"{"jsonrpc":"2.0","id":3,"method":"elicitation/create","params":{"mode":"form","sessionId":"s","toolCallId":"toolu_01Ask","message":"Please answer the following questions.","requestedSchema":{"type":"object","properties":{"question_0":{"type":"string","title":"Database","description":"Which database should hold the tide tables?","oneOf":[{"const":"Postgres","title":"Postgres","description":"The one in production"},{"const":"SQLite","title":"SQLite"}]},"question_0_custom":{"type":"string","title":"Other","_meta":AIR0},"question_1":{"type":"array","title":"Ports","description":"Which ports should it chart?","items":{"anyOf":[{"const":"Whitby","title":"Whitby"},{"const":"Staithes","title":"Staithes"},{"const":"Robin Hood's Bay","title":"Robin Hood's Bay"}]}},"question_1_custom":{"type":"string","title":"Other","_meta":AIR1}}}}}"#
            .replace("AIR0", &air("question_0").to_string())
            .replace("AIR1", &air("question_1").to_string());
        let (request, form) = asked(&line, 1).unwrap();
        assert_eq!(
            (request.id.as_str(), request.title.as_str()),
            ("toolu_01Ask", "Please answer the following questions.")
        );
        assert_eq!(request.choices.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>(), [SKIP]);
        let [database, ports] = request.questions.as_slice() else { panic!("two questions: {:?}", request.questions) };
        assert_eq!(
            (database.header.as_str(), database.text.as_str()),
            ("Database", "Which database should hold the tide tables?")
        );
        assert_eq!(picks(database), [("Postgres", "Postgres"), ("SQLite", "SQLite")]);
        assert_eq!(database.options[0].about, "The one in production");
        assert!(!database.many && database.own && ports.many && ports.own);
        let answers = [
            QuestionAnswer { question: "question_0".into(), picked: vec!["SQLite".into()], written: "for now".into() },
            QuestionAnswer {
                question: "question_1".into(),
                picked: vec!["Whitby".into(), "Robin Hood's Bay".into()],
                written: String::new(),
            },
        ];
        assert_eq!(
            form.filled(&answers).unwrap(),
            json!({ "action": "accept", "content": {
                "question_0": "SQLite", "question_0_custom": "for now", "question_1": ["Whitby", "Robin Hood's Bay"] } })
        );
    }

    #[test]
    fn antigravitys_question_is_asked_in_its_title_with_its_other_box_beside_its_options() {
        // As agy 1.5.20 asks it: options named by number, the question in the field's title.
        let line = r#"{"jsonrpc": "2.0", "method": "elicitation/create", "params": {"sessionId": "8fd11088-1db4-4cf7-b9f4-ceb0ebab86a9", "toolCallId": "call_713356694650135578", "mode": "form", "message": "The agent has a question.", "requestedSchema": {"type": "object", "properties": {"q1": {"type": "string", "title": "What should the new file be called?", "oneOf": [{"const": "1", "title": "(Recommended) notes.md"}, {"const": "2", "title": "readme-notes.md"}]}, "q1_other": {"type": "string", "title": "Other", "description": "Optional free-form answer to: What should the new file be called?"}}}}, "id": "1"}"#;
        let (request, form) = asked(line, 1).unwrap();
        let asks = "What should the new file be called?";
        assert_eq!((request.id.as_str(), request.title.as_str()), ("call_713356694650135578", asks));
        let [named] = request.questions.as_slice() else { panic!("one question: {:?}", request.questions) };
        assert_eq!((named.header.as_str(), named.text.as_str(), named.own, named.many), ("", asks, true, false));
        assert_eq!(picks(named), [("1", "notes.md (Recommended)"), ("2", "readme-notes.md")]);
        assert_eq!(named.options[0].about, "");
        let answers = [QuestionAnswer { question: "q1".into(), picked: vec!["2".into()], written: "or notes/".into() }];
        assert_eq!(
            form.filled(&answers).unwrap(),
            json!({ "action": "accept", "content": { "q1": "2", "q1_other": "or notes/" } })
        );
        assert_eq!(recommended("Postgres (Recommended)".into()), "Postgres (Recommended)", "where Claude writes it");
        assert_eq!(recommended("(Recommended)".into()), "(Recommended)", "a name of nothing else stays");
    }

    #[test]
    fn required_fields_and_numeric_input_are_validated_before_submission() {
        let (request,form)=asked_with(json!({"requestedSchema":{"properties":{"count":{"type":"integer"},"name":{"type":"string"}},"required":["count","name"]}})).unwrap();
        let count = request.questions.iter().find(|q| q.id == "count").unwrap();
        let mut answer = QuestionAnswer { question: "count".into(), written: "abc".into(), ..Default::default() };
        assert!(count.answer_error(Some(&answer)).is_some());
        assert!(request.questions.iter().find(|q| q.id == "name").unwrap().answer_error(None).is_some());
        answer.written = "3".into();
        assert!(count.answer_error(Some(&answer)).is_none());
        assert!(form.filled(std::slice::from_ref(&answer)).is_none());
        let name = QuestionAnswer { question: "name".into(), written: "Ada".into(), ..Default::default() };
        assert_eq!(form.filled(&[answer.clone(), name.clone()]).unwrap()["content"]["count"], 3);
        answer.written = "abc".into();
        assert!(form.filled(&[answer, name]).is_none());
    }

    #[test]
    fn one_question_is_asked_in_the_words_of_the_message_and_named_by_its_title() {
        let (request, form) = asked_with(json!({ "mode": "form", "message": "Which ports should it chart?",
            "requestedSchema": { "type": "object", "properties": {
                "question_0": { "type": "array", "title": "Ports", "items": { "anyOf": [{ "const": "Whitby", "title": "Whitby" }] } },
                "question_0_custom": { "type": "string", "title": "Other" } } } }))
        .unwrap();
        assert_eq!(request.title, "Which ports should it chart?");
        let [ports] = request.questions.as_slice() else { panic!("one question") };
        assert_eq!(
            (ports.header.as_str(), ports.text.as_str(), ports.own),
            ("Ports", "Which ports should it chart?", true)
        );
        let written =
            [QuestionAnswer { question: "question_0".into(), picked: Vec::new(), written: "Scarborough".into() }];
        assert_eq!(
            form.filled(&written).unwrap(),
            json!({ "action": "accept", "content": { "question_0_custom": "Scarborough" } })
        );
    }

    #[test]
    fn codexs_questions_keep_their_order_and_a_note_goes_beside_its_pick() {
        let line = r#"{"jsonrpc":"2.0","id":4,"method":"elicitation/create","params":{"mode":"form","message":"Codex needs your input","requestedSchema":{"type":"object","properties":{"styling":{"type":"string","title":"How should the chart be styled?","description":"Styling","oneOf":[{"const":"Plain","title":"Plain"},{"const":"Tidal","title":"Tidal","description":"Blues"}]},"styling_note":{"type":"string","title":"Additional answer or note","_meta":{"codex":{"questionId":"styling","role":"user_note"}}},"audience":{"type":"string","title":"Who reads it?"}}}}}"#;
        let (request, form) = asked(line, 2).unwrap();
        let ids: Vec<&str> = request.questions.iter().map(|question| question.id.as_str()).collect();
        assert_eq!(ids, ["styling", "audience"], "in the order asked, not the order of their names");
        let styling = &request.questions[0];
        assert_eq!(
            (styling.header.as_str(), styling.text.as_str(), styling.own),
            ("Styling", "How should the chart be styled?", true)
        );
        assert!(request.questions[1].options.is_empty() && !request.questions[1].own);
        assert_eq!(request.title, "Codex needs your input");
        let answers = [
            QuestionAnswer { question: "styling".into(), picked: vec!["Tidal".into()], written: "darker".into() },
            QuestionAnswer { question: "audience".into(), picked: Vec::new(), written: "  Harbour masters ".into() },
        ];
        assert_eq!(
            form.filled(&answers).unwrap(),
            json!({ "action": "accept", "content": { "styling": "Tidal", "styling_note": "darker", "audience": "Harbour masters" } })
        );
    }

    #[test]
    fn a_servers_form_asks_yes_or_no_and_numbers_and_what_cannot_be_shown_is_no_question() {
        let line = r#"{"jsonrpc":"2.0","id":5,"method":"elicitation/create","params":{"message":"Set up the tide gauge","requestedSchema":{"type":"object","properties":{"metric":{"type":"boolean","title":"Metric","description":"Use metres?"},"port":{"type":"string","title":"Port","enum":["whitby","staithes"],"enumNames":["Whitby","Staithes"]},"every":{"type":"integer","title":"Minutes between readings"},"shape":{"type":"object","title":"Nothing to show"}}}}}"#;
        let (request, form) = asked(line, 3).unwrap();
        let ids: Vec<&str> = request.questions.iter().map(|question| question.id.as_str()).collect();
        assert_eq!(ids, ["metric", "port", "every"]);
        assert_eq!(picks(&request.questions[0]), [("true", "Yes"), ("false", "No")]);
        assert_eq!(picks(&request.questions[1]), [("whitby", "Whitby"), ("staithes", "Staithes")]);
        let answers = [
            QuestionAnswer { question: "metric".into(), picked: vec!["false".into()], written: String::new() },
            QuestionAnswer { question: "port".into(), picked: vec!["staithes".into()], written: String::new() },
            QuestionAnswer { question: "every".into(), picked: Vec::new(), written: "15".into() },
        ];
        assert_eq!(
            form.filled(&answers).unwrap(),
            json!({ "action": "accept", "content": { "metric": false, "port": "staithes", "every": 15 } })
        );
        let consent = asked_with(json!({ "mode": "form", "message": "Fable declined this request. Retry with Opus?",
            "requestedSchema": { "type": "object", "properties": { "choice": { "type": "string", "oneOf": [
                { "const": "retry_fallback", "title": "Retry with Opus" }, { "const": "keep_refusal", "title": "Keep the refusal" }] } } } }));
        let (consent, _) = consent.unwrap();
        let [retry] = consent.questions.as_slice() else { panic!("one question") };
        assert_eq!((retry.header.as_str(), retry.text.as_str()), ("", "Fable declined this request. Retry with Opus?"));
        let (url_req, url_form) =
            asked_with(json!({ "mode": "url", "elicitationId": "el_1", "message": "Sign in to GitHub", "url": "https://github.com/login/oauth/authorize" })).unwrap();
        assert_eq!(url_req.title, "Sign in to GitHub");
        assert_eq!(url_req.url.as_deref(), Some("https://github.com/login/oauth/authorize"));
        assert_eq!(url_req.what.as_deref(), Some("github.com"));
        assert_eq!(url_form.elicitation_id(), Some("el_1"));
        assert_eq!(url_form.chose(ACCEPT), json!({ "action": "accept" }));
        assert_eq!(url_form.chose(DECLINE), json!({ "action": "decline" }));
        assert!(asked_with(json!({ "mode": "url", "message": "Bad", "url": "javascript:alert(1)" })).is_none());

        let (confirm_req, confirm_form) = asked_with(json!({
            "mode": "openai/form",
            "toolCallId": "call_gh_1",
            "message": "Allow GitHub to create a pull request?",
            "requestedSchema": { "type": "object", "properties": {} }
        }))
        .unwrap();
        assert_eq!(confirm_req.id, "call_gh_1");
        assert_eq!(confirm_req.title, "Allow GitHub to create a pull request?");
        assert!(confirm_req.questions.is_empty());
        assert_eq!(confirm_form.chose(ACCEPT), json!({ "action": "accept", "content": {} }));
        assert_eq!(confirm_form.chose(DECLINE), json!({ "action": "decline" }));

        assert!(asked_with(json!({ "message": "", "requestedSchema": { "type": "object", "properties": {} } })).is_none());
        assert!(
            asked_with(json!({ "message": "Unrenderable", "requestedSchema": { "type": "object", "properties": { "shape": { "type": "object" } } } }))
                .is_none()
        );
    }
}
