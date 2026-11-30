use std::collections::HashMap;

use serde_json::Value;
use tern_proto::{AgentCommand, AgentOption, Choice, ChoiceKind, OptionChoice, PlanItem, PlanState, Request};

const STEP: usize = 140;
const SENTENCE: usize = 240;
const SUMS_UP: &str = "The agent is summing up the work so far so that it can go on. This can take a minute or two";
const SUMMED_UP: &str = "The agent summed up the work so far so that it could go on";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shown {
    Step(String),
    Said(String),
    Picture(super::Picture),
    Plan(Vec<PlanItem>),
}

#[derive(Default)]
struct Call {
    title: String,
    tool: String,
    kind: String,
    purpose: Option<String>,
    shown: bool,
    read: Option<String>,
    pictured: usize,
}

#[derive(Default)]
pub(super) struct Turn {
    calls: HashMap<String, Call>,
    plan: String,
    planned: Vec<PlanItem>,
    message: String,
    summing: Option<String>,
    thought: String,
    thinking: String,
}

fn named(thought: &str) -> Option<(String, usize)> {
    let marks: Vec<usize> = thought.match_indices("**").map(|(at, _)| at).collect();
    let (pairs, _) = marks.as_chunks::<2>();
    let end = pairs.last()?[1] + 2;
    let own_line = |start: usize| {
        let before = thought[..start].trim_end_matches([' ', '\t']);
        before.is_empty() || before.ends_with('\n')
    };
    let name = pairs
        .iter()
        .rev()
        .find(|[start, _]| own_line(*start))
        .map(|[start, end]| line(&thought[start + 2..*end], STEP));
    Some((name.unwrap_or_default(), end))
}

fn line(text: &str, most: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most {
        return one;
    }
    let cut: String = one.chars().take(most).collect();
    let kept = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}…", kept.trim_end_matches([',', ';', ':', '.']))
}

fn step(call: &Call) -> Option<String> {
    let title = call.title.trim();
    let own = super::tool::is_named(title) || super::tool::is_named(&call.tool);
    if title.is_empty() || title == "ToolSearch" || own {
        return None;
    }
    let words = match (&call.purpose, call.kind.as_str()) {
        (Some(purpose), _) => purpose.clone(),
        (None, "execute") => format!("Run {title}"),
        (None, _) => title.to_owned(),
    };
    Some(line(&words, STEP))
}

impl Turn {
    fn said(&mut self) -> Option<Shown> {
        let said = std::mem::take(&mut self.message);
        Some(said.trim()).filter(|said| !said.is_empty()).map(|said| Shown::Said(said.to_owned()))
    }

    pub(super) fn saying(&self) -> Option<&str> {
        Some(self.message.trim()).filter(|said| !said.is_empty())
    }

    pub(super) fn shown(&mut self, update: &Value) -> Vec<Shown> {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let step = self.step(update);
        let went_on = match kind {
            "tool_call" => true,
            "compaction_update" => update["status"] != "cancelled",
            "plan" | "agent_thought_chunk" => step.is_some(),
            _ => false,
        };
        let said = if went_on { self.said() } else { None };
        let planned = self.planned(update);
        let pictures = self.pictures(update);
        said.into_iter().chain(planned).chain(step.map(Shown::Step)).chain(pictures).collect()
    }

    fn planned(&mut self, update: &Value) -> Option<Shown> {
        if update["sessionUpdate"] != "plan" {
            return None;
        }
        let item = |entry: &Value| {
            let text = line(entry["content"].as_str()?, SENTENCE);
            let state = match entry["status"].as_str() {
                Some("completed") => PlanState::Done,
                Some("in_progress") => PlanState::Going,
                _ => PlanState::Waiting,
            };
            (!text.is_empty()).then_some(PlanItem { text, state })
        };
        let items: Vec<PlanItem> = update["entries"].as_array()?.iter().filter_map(item).collect();
        (items != self.planned).then(|| {
            self.planned.clone_from(&items);
            Shown::Plan(items)
        })
    }

    fn pictures(&mut self, update: &Value) -> Vec<Shown> {
        let Some(call) = update["toolCallId"].as_str().and_then(|id| self.calls.get_mut(id)) else {
            return Vec::new();
        };
        let blocks = update["content"].as_array().map(Vec::as_slice).unwrap_or_default();
        let images: Vec<&Value> =
            blocks.iter().map(|part| &part["content"]).filter(|block| block["type"] == "image").collect();
        let read = call.read.clone();
        let fresh = images.iter().skip(call.pictured).filter_map(|block| {
            let kind = block["mimeType"].as_str()?.to_owned();
            let tern_proto::Bytes(bytes) = serde_json::from_value(block["data"].clone()).ok()?;
            (!bytes.is_empty()).then(|| Shown::Picture(super::Picture { kind, bytes, read: read.clone() }))
        });
        let fresh = fresh.collect();
        call.pictured = call.pictured.max(images.len());
        fresh
    }

    fn step(&mut self, update: &Value) -> Option<String> {
        match update["sessionUpdate"].as_str()? {
            "agent_message_chunk" => {
                self.message.push_str(update["content"]["text"].as_str().unwrap_or(""));
                None
            }
            "agent_thought_chunk" => {
                self.thought.push_str(update["content"]["text"].as_str().unwrap_or(""));
                let Some((name, end)) = named(&self.thought) else {
                    if !self.thought.contains("**") {
                        self.thought.clear();
                    }
                    return None;
                };
                self.thought.drain(..end);
                (!name.is_empty() && name != self.thinking).then(|| {
                    self.thinking.clone_from(&name);
                    name
                })
            }
            "plan" => {
                let doing = update["entries"].as_array()?.iter().find(|entry| entry["status"] == "in_progress")?;
                let doing = line(doing["content"].as_str()?, STEP);
                (doing != self.plan && !doing.is_empty()).then(|| {
                    self.plan.clone_from(&doing);
                    doing
                })
            }
            kind @ ("tool_call" | "tool_call_update") => {
                let call = self.calls.entry(update["toolCallId"].as_str()?.to_owned()).or_default();
                if let Some(tool) = update["_meta"]["claudeCode"]["toolName"].as_str() {
                    tool.clone_into(&mut call.tool);
                }
                if let Some(of) = update["kind"].as_str() {
                    of.clone_into(&mut call.kind);
                }
                if let Some(title) = update["title"].as_str() {
                    title.clone_into(&mut call.title);
                }
                if let Some(purpose) = update["rawInput"]["description"].as_str().filter(|said| !said.trim().is_empty())
                {
                    call.purpose = Some(purpose.to_owned());
                }
                if let Some(read) = update["rawInput"]["file_path"].as_str() {
                    call.read = Some(read.to_owned());
                }
                let named = update["title"].is_string()
                    && (kind == "tool_call_update"
                        || update["rawInput"].as_object().is_some_and(|input| !input.is_empty()));
                let waits = kind == "tool_call_update" && call.kind == "execute" && call.purpose.is_none();
                let going = matches!(update["status"].as_str(), Some("in_progress" | "completed" | "failed"));
                if call.shown || !(going || named && !waits) {
                    return None;
                }
                call.shown = true;
                step(call)
            }
            "compaction_update" => {
                let status = update["status"].as_str()?;
                if status == "failed" {
                    let why = update["error"].as_str().map(str::trim).filter(|why| !why.is_empty());
                    let failed = "The agent could not sum up the work so far";
                    return Some(line(&why.map_or_else(|| failed.to_owned(), |why| format!("{failed}: {why}")), STEP));
                }
                let id = update["compactionId"].as_str().unwrap_or_default();
                if status == "cancelled" || self.summing.as_deref() == Some(id) {
                    return None;
                }
                self.summing = Some(id.to_owned());
                Some(if status == "in_progress" { SUMS_UP } else { SUMMED_UP }.to_owned())
            }
            _ => None,
        }
    }

    pub(super) fn message(&self) -> &str {
        self.message.trim()
    }
}

pub(crate) fn opening(message: &str) -> String {
    let parts = || message.split("\n\n").map(str::trim).filter(|part| !part.is_empty() && !part.starts_with("```"));
    let Some(first) = parts().find(|part| !part.starts_with('#')).or_else(|| parts().next()) else {
        return String::new();
    };
    let plain = first.trim_start_matches(['#', '>', '-', '*', ' ']).replace("**", "").replace('`', "");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut ends = plain
        .match_indices(['.', '!', '?'])
        .filter(|(at, _)| plain[at + 1..].chars().next().is_none_or(char::is_whitespace));
    let cut = ends.nth(1).map_or(plain.len(), |(at, _)| at + 1);
    line(&plain[..cut], SENTENCE)
}

pub(super) fn request(params: &Value, nth: u32) -> Request {
    let call = &params["toolCall"];
    let choices = params["options"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(|option| {
        Some(Choice {
            id: option["optionId"].as_str()?.to_owned(),
            name: option["name"].as_str()?.to_owned(),
            kind: serde_json::from_value(option["kind"].clone()).unwrap_or(ChoiceKind::Other),
        })
    });
    let purpose = call["rawInput"]["description"].as_str().map(str::trim).filter(|said| !said.is_empty());
    Request {
        id: call["toolCallId"].as_str().map_or_else(|| format!("r{nth}"), str::to_owned),
        title: purpose.map_or_else(|| "It asks to be allowed this.".to_owned(), |said| line(said, SENTENCE)),
        what: call["title"].as_str().map(str::trim).filter(|title| !title.is_empty()).map(str::to_owned),
        choices: choices.collect(),
    }
}

pub(super) fn commands(said: &Value) -> Vec<AgentCommand> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let command = |offered: &Value| {
        let name = text(&offered["name"]);
        let name = name.trim_start_matches('/').to_owned();
        (!name.is_empty()).then(|| AgentCommand {
            name,
            about: text(&offered["description"]),
            hint: text(&offered["input"]["hint"]),
        })
    };
    said["availableCommands"].as_array().map(|all| all.iter().filter_map(command).collect()).unwrap_or_default()
}

pub(super) fn options(said: &Value) -> Vec<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let choice = |offered: &Value| {
        let value = offered["value"].as_str()?.to_owned();
        Some(OptionChoice { name: text(&offered["name"]), about: text(&offered["description"]), value })
    };
    let option = |declared: &Value| {
        if declared["type"].as_str().is_some_and(|kind| kind != "select") {
            return None;
        }
        let listed = declared["options"].as_array()?;
        let choices: Vec<OptionChoice> = listed
            .iter()
            .flat_map(|entry| match entry["options"].as_array() {
                Some(group) => group.iter().filter_map(choice).collect::<Vec<_>>(),
                None => choice(entry).into_iter().collect(),
            })
            .collect();
        let id = declared["id"].as_str().filter(|id| !id.is_empty())?.to_owned();
        (!choices.is_empty()).then(|| AgentOption {
            id,
            name: text(&declared["name"]),
            about: text(&declared["description"]),
            choices,
            current: text(&declared["currentValue"]),
            chosen: String::new(),
        })
    };
    said["configOptions"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(option).collect()
}

const LONGEST_NAME: usize = 80;

pub(super) fn session_name(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "session_info_update" {
        return None;
    }
    let words: Vec<&str> = update["title"].as_str()?.split_whitespace().collect();
    let name = words.join(" ");
    let name = name.trim_matches(|letter: char| matches!(letter, '"' | '\u{201c}' | '\u{201d}' | '.')).trim();
    match name.char_indices().nth(LONGEST_NAME) {
        _ if name.is_empty() => None,
        Some((cut, _)) => Some(format!("{}\u{2026}", name[..cut].trim_end())),
        None => Some(name.to_owned()),
    }
}

pub(super) fn predicted(update: &Value) -> Option<Option<String>> {
    if update["sessionUpdate"] != "prompt_suggestions_update" {
        return None;
    }
    let first = update["suggestions"].as_array().and_then(|all| all.first());
    let text = first.and_then(|first| first["prompt"].as_array()).map(|blocks| {
        blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join(" ").trim().to_owned()
    });
    Some(text.filter(|text| !text.is_empty()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_names_codex_gives_its_thoughts_are_steps_and_a_thought_with_none_is_not() {
        let mut turn = Turn::default();
        let thought =
            |text: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } });
        let mut shown = Vec::new();
        for text in [
            "**Checking requ",
            "ired guidance**\n\nI need to look at the **AGENTS.md** first.",
            "\n\n**Reading the docs**\n\nThen",
        ] {
            shown.extend(turn.shown(&thought(text)));
        }
        assert_eq!(
            shown,
            vec![Shown::Step("Checking required guidance".to_owned()), Shown::Step("Reading the docs".to_owned())]
        );
        assert!(turn.shown(&thought("I should read the file before I change it.")).is_empty());
        assert_eq!(turn.message(), "");
    }

    #[test]
    fn the_name_an_agent_gives_its_session_is_one_plain_line() {
        let info = |title: Value| json!({ "sessionUpdate": "session_info_update", "title": title });
        assert_eq!(session_name(&info(json!("Fix the tax totals"))).as_deref(), Some("Fix the tax totals"));
        assert_eq!(
            session_name(&info(json!("  \u{201c}Fix the\n tax totals.\u{201d} "))).as_deref(),
            Some("Fix the tax totals")
        );
        assert_eq!(session_name(&info(json!("   "))), None);
        assert_eq!(session_name(&info(Value::Null)), None);
        assert_eq!(session_name(&json!({ "sessionUpdate": "session_info_update", "_meta": {} })), None);
        assert_eq!(session_name(&json!({ "sessionUpdate": "plan", "title": "Fix the tax totals" })), None);
        let long = session_name(&info(json!("word ".repeat(40)))).unwrap();
        assert!(long.ends_with('\u{2026}') && long.chars().count() <= LONGEST_NAME + 1, "{long}");
    }

    #[test]
    fn a_call_named_in_an_update_becomes_one_step() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit", "kind": "edit", "rawInput": {}, "status": "pending" });
        assert_eq!(turn.step(&open), None);
        let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "rawInput": { "file_path": "/repo/calc.py" } });
        assert_eq!(turn.step(&named).as_deref(), Some("Edit calc.py"));
        let more = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "status": "completed" });
        assert_eq!(turn.step(&more), None);
    }

    #[test]
    fn a_command_reads_as_what_it_is_for() {
        let mut turn = Turn::default();
        let recorded = [
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call", "name": "Bash", "rawInput": {}, "status": "pending", "title": "Terminal", "kind": "execute" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "rawInput": { "command": "cd /code/tide-tables && ls -la && cat README* && echo ---- && cat tides.csv" }, "title": "cd /code/tide-tables && ls -la && cat README* && echo ---- && cat tides.csv" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "rawInput": { "command": "ls -la && cat README* && echo ---- && cat tides.csv", "description": "List files and show README and tides.csv" }, "title": "ls -la && cat README* && echo ---- && cat tides.csv" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "status": "completed" }),
        ];
        let steps: Vec<String> = recorded.iter().filter_map(|update| turn.step(update)).collect();
        assert_eq!(steps, ["List files and show README and tides.csv"]);
    }

    #[test]
    fn a_command_with_no_purpose_is_said_to_be_run_and_a_long_one_is_cut() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Terminal", "kind": "execute", "rawInput": {} });
        assert_eq!(turn.step(&open), None);
        let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "python3 -m unittest", "rawInput": { "command": "python3 -m unittest" } });
        assert_eq!(turn.step(&named), None);
        let going = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress" });
        assert_eq!(turn.step(&going).as_deref(), Some("Run python3 -m unittest"));
        let long = format!("cargo test {}", "--package one ".repeat(20));
        let at_once = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": long, "kind": "execute", "rawInput": { "command": long } });
        let shown = turn.step(&at_once).unwrap();
        assert!(
            shown.starts_with("Run cargo test --package one")
                && shown.ends_with('…')
                && shown.chars().count() <= STEP + 1,
            "{shown}"
        );
    }

    #[test]
    fn a_picture_a_tool_gives_back_is_shown_once_with_the_file_it_was_read_from() {
        let mut turn = Turn::default();
        let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read shot.png", "kind": "read", "rawInput": { "file_path": "/code/out/shot.png" } });
        assert_eq!(turn.shown(&read), [Shown::Step("Read shot.png".to_owned())]);
        let image =
            json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": "iVBORw==" } });
        let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [image] });
        let picture = super::super::Picture {
            kind: "image/png".to_owned(),
            bytes: vec![0x89, b'P', b'N', b'G'],
            read: Some("/code/out/shot.png".to_owned()),
        };
        assert_eq!(turn.shown(&done), [Shown::Picture(picture)]);
        assert_eq!(turn.shown(&done), [], "a picture is not shown again");
    }

    #[test]
    fn a_call_never_named_shows_as_it_was_opened_and_a_tool_search_never_shows() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Fetch", "kind": "fetch", "rawInput": {} });
        assert_eq!(turn.step(&open), None);
        let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" });
        assert_eq!(turn.step(&done).as_deref(), Some("Fetch"));
        let search = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "ToolSearch", "kind": "other", "rawInput": {} });
        assert_eq!(turn.step(&search), None);
        let found = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "completed" });
        assert_eq!(turn.step(&found), None);
    }

    #[test]
    fn the_plan_entry_in_progress_is_a_step_once() {
        let mut turn = Turn::default();
        let plan = json!({ "sessionUpdate": "plan", "entries": [
            { "content": "Find every use of postcode", "status": "completed" },
            { "content": "Rename the field", "status": "in_progress" },
            { "content": "Run the tests", "status": "pending" } ] });
        assert_eq!(turn.step(&plan).as_deref(), Some("Rename the field"));
        assert_eq!(turn.step(&plan), None);
    }

    #[test]
    fn a_plan_is_shown_whole_each_time_it_changes() {
        let mut turn = Turn::default();
        let plan = |second: &str| {
            json!({ "sessionUpdate": "plan", "entries": [
                { "content": "Find every use of postcode", "status": "completed" },
                { "content": "Rename the field", "status": second },
                { "content": "Run the tests", "status": "pending" } ] })
        };
        let item = |text: &str, state| PlanItem { text: text.to_owned(), state };
        let shown = turn.shown(&plan("in_progress"));
        assert_eq!(
            shown[0],
            Shown::Plan(vec![
                item("Find every use of postcode", PlanState::Done),
                item("Rename the field", PlanState::Going),
                item("Run the tests", PlanState::Waiting),
            ])
        );
        assert_eq!(shown[1], Shown::Step("Rename the field".to_owned()));
        assert_eq!(turn.shown(&plan("in_progress")), [], "the same plan again shows nothing");
        let done = turn.shown(&plan("completed"));
        assert!(matches!(&done[..], [Shown::Plan(items)] if items[1].state == PlanState::Done));
    }

    #[test]
    fn the_last_message_is_what_was_said_after_the_last_tool() {
        let mut turn = Turn::default();
        let says =
            |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        assert_eq!(turn.shown(&says("I'll look at the tests first.")), []);
        let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read cart.spec.ts", "kind": "read", "rawInput": { "path": "cart.spec.ts" } });
        assert_eq!(
            turn.shown(&read),
            [Shown::Said("I'll look at the tests first.".into()), Shown::Step("Read cart.spec.ts".into())]
        );
        let run = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Run it", "kind": "other", "rawInput": { "n": 50 } });
        assert_eq!(turn.shown(&run), [Shown::Step("Run it".into())]);
        turn.shown(&says("The timer was the cause. "));
        turn.shown(&says("It is fixed."));
        assert_eq!(turn.message(), "The timer was the cause. It is fixed.");
    }

    #[test]
    fn a_call_of_terns_own_tool_is_no_step_by_its_title_or_by_its_name() {
        let mut turn = Turn::default();
        let by_title = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "mcp__tern__start_session", "kind": "other", "rawInput": { "computer": "The studio PC" } });
        assert_eq!(turn.shown(&by_title), []);
        let named = json!({ "claudeCode": { "toolName": "mcp__tern__list_computers" } });
        let by_name = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "List computers", "kind": "other", "rawInput": { "all": true }, "_meta": named });
        assert_eq!(turn.shown(&by_name), []);
    }

    #[test]
    fn a_sessions_sentence_is_the_opening_of_the_message() {
        assert_eq!(
            opening("**Fixed.** The timer in `cart.spec.ts` was the cause. I ran it 50 times.\n\n- one\n- two"),
            "Fixed. The timer in cart.spec.ts was the cause."
        );
        assert_eq!(
            opening("## Summary\n\nIt uses v2.1 of the API. No changes were needed. More."),
            "It uses v2.1 of the API. No changes were needed."
        );
        assert_eq!(opening("# Only a heading"), "Only a heading");
        assert_eq!(opening("One line with no full stop"), "One line with no full stop");
        assert_eq!(opening(""), "");
        assert!(opening(&"word ".repeat(100)).chars().count() <= SENTENCE + 1);
    }

    #[test]
    fn a_prediction_is_the_first_suggestion_and_an_empty_list_withdraws_it() {
        let says = json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": [{ "prompt": [{ "type": "text", "text": " Add Thursday's times " }] }] });
        assert_eq!(predicted(&says), Some(Some("Add Thursday's times".into())));
        let withdraws = json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": [] });
        assert_eq!(predicted(&withdraws), Some(None));
        assert_eq!(predicted(&json!({ "sessionUpdate": "plan", "entries": [] })), None);
    }

    #[test]
    fn summing_up_a_long_agent_session_is_one_step_in_plain_words() {
        let mut turn = Turn::default();
        turn.shown(
            &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Before." } }),
        );
        let begun = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress" });
        assert_eq!(turn.shown(&begun), [Shown::Said("Before.".into()), Shown::Step(SUMS_UP.into())]);
        let kept = json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": { "type": "text", "text": "The person asked" } });
        assert_eq!(turn.step(&kept), None);
        let done = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "completed", "summary": [{ "type": "text", "text": "The person asked" }] });
        assert_eq!(turn.step(&done), None);
        assert_eq!(turn.message(), "");
        let late = json!({ "sessionUpdate": "compaction_update", "compactionId": "c2", "status": "completed" });
        assert_eq!(turn.step(&late).as_deref(), Some(SUMMED_UP));
        let failed = json!({ "sessionUpdate": "compaction_update", "compactionId": "c3", "status": "failed", "error": "Not enough messages to compact." });
        assert_eq!(
            turn.step(&failed).as_deref(),
            Some("The agent could not sum up the work so far: Not enough messages to compact.")
        );
        let called_off = json!({ "sessionUpdate": "compaction_update", "compactionId": "c4", "status": "cancelled" });
        assert_eq!(turn.step(&called_off), None);
    }

    #[test]
    fn a_request_keeps_the_agents_own_choices() {
        let asked = json!({
            "toolCall": { "toolCallId": "toolu_01Fji", "rawInput": { "command": "echo y > asked.txt", "description": "Create asked.txt containing y" }, "title": "echo y > asked.txt", "kind": "execute" },
            "options": [
                { "optionId": "allow-once", "name": "Yes", "kind": "allow_once" },
                { "optionId": "allow-with-updates", "name": "Yes, and allow access to repo-a/ and echo y * commands", "kind": "allow_always" },
                { "optionId": "reject", "name": "No", "kind": "reject_once" },
                { "optionId": "later", "name": "Ask me later", "kind": "a_kind_added_since" }
            ]
        });
        let request = request(&asked, 1);
        assert_eq!((request.id.as_str(), request.title.as_str()), ("toolu_01Fji", "Create asked.txt containing y"));
        assert_eq!(request.what.as_deref(), Some("echo y > asked.txt"));
        let kinds: Vec<_> = request.choices.iter().map(|choice| choice.kind).collect();
        assert_eq!(kinds, [ChoiceKind::AllowOnce, ChoiceKind::AllowAlways, ChoiceKind::RejectOnce, ChoiceKind::Other]);
        assert_eq!(request.choices[1].name, "Yes, and allow access to repo-a/ and echo y * commands");
        let bare = super::request(&json!({ "options": [] }), 4);
        assert_eq!((bare.id.as_str(), bare.title.as_str(), bare.what), ("r4", "It asks to be allowed this.", None));
    }
}
