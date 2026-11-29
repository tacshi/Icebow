//! Turns what an agent reports over ACP into what a session shows: steps a person can read, and the
//! agent's last message (`docs/agent-adapter.md`, "Events"). No model writes these; they are the
//! agent's own titles, tidied.

use std::collections::HashMap;

use serde_json::Value;
use tern_proto::{AgentCommand, AgentOption, Choice, ChoiceKind, OptionChoice, Request};

/// The longest a step is shown at.
const STEP: usize = 140;
/// The longest a session's one sentence is.
const SENTENCE: usize = 240;
/// What a session says while its agent makes a long agent session shorter (agents call it compaction):
/// the agent goes quiet for a while, and a person should know why.
const SUMS_UP: &str = "The agent is summing up the work so far so that it can go on. This can take a minute or two";
/// The same, heard only once it was over.
const SUMMED_UP: &str = "The agent summed up the work so far so that it could go on";

/// What an update from the agent adds to what a session shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shown {
    /// Something it did, as a sentence.
    Step(String),
    /// What it said before it went on working, in its own words.
    Said(String),
}

/// A tool call the agent has reported, by its id.
#[derive(Default)]
struct Call {
    title: String,
    /// The tool's own name, where the agent gives it apart from the title it shows.
    tool: String,
    kind: String,
    /// What the agent says a command is for, where it says.
    purpose: Option<String>,
    /// Whether it has been shown as a step.
    shown: bool,
}

/// What one turn has reported so far.
#[derive(Default)]
pub(super) struct Turn {
    calls: HashMap<String, Call>,
    /// The plan entry last shown.
    plan: String,
    /// The agent's words since its last tool call: at the end of the turn, its last message.
    message: String,
    /// The summing up last said, by the agent's id for it.
    summing: Option<String>,
    /// What the agent thought since the last name it gave a thought, and that name.
    thought: String,
    thinking: String,
}

/// The last name the agent gave a thought in `thought`, as Codex names each with a line of its
/// own in bold ("**Checking the tests**"), and where in `thought` that bold run ends. A bold
/// run within a line names nothing, and one not yet closed is not counted yet.
fn named(thought: &str) -> Option<(String, usize)> {
    let marks: Vec<usize> = thought.match_indices("**").map(|(at, _)| at).collect();
    // The marks pair up in order, each pair a bold run.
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

/// One line, no longer than `most`, cut at a word.
fn line(text: &str, most: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most {
        return one;
    }
    let cut: String = one.chars().take(most).collect();
    let kept = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}…", kept.trim_end_matches([',', ';', ':', '.']))
}

/// A tool call as a step. A command reads as what it is for, or else is said to be run; anything
/// else reads as the agent titled it.
fn step(call: &Call) -> Option<String> {
    let title = call.title.trim();
    // The agent looking through its own tools is not something it did for the person, and
    // what it does with a tool of Tern's the host says itself, in words of its own.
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
    /// What the agent said since its last tool call, taken: it went on working after it, so
    /// these were words on its way and not its last.
    fn said(&mut self) -> Option<Shown> {
        let said = std::mem::take(&mut self.message);
        Some(said.trim()).filter(|said| !said.is_empty()).map(|said| Shown::Said(said.to_owned()))
    }

    /// What the agent is saying now, so far: its words since its last tool call, which it has
    /// not finished. `None` while it says nothing.
    pub(super) fn saying(&self) -> Option<&str> {
        Some(self.message.trim()).filter(|said| !said.is_empty())
    }

    /// One `session/update` from the agent: what it adds to what the session shows, in order.
    pub(super) fn shown(&mut self, update: &Value) -> Vec<Shown> {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let step = self.step(update);
        // It went on working: it reached for a tool, began to sum up, or took up the next thing
        // on its plan. What it said before that was said on its way, and comes first.
        let went_on = match kind {
            "tool_call" => true,
            "compaction_update" => update["status"] != "cancelled",
            "plan" | "agent_thought_chunk" => step.is_some(),
            _ => false,
        };
        let said = if went_on { self.said() } else { None };
        said.into_iter().chain(step.map(Shown::Step)).collect()
    }

    /// The step this update makes, if it makes one.
    fn step(&mut self, update: &Value) -> Option<String> {
        match update["sessionUpdate"].as_str()? {
            "agent_message_chunk" => {
                self.message.push_str(update["content"]["text"].as_str().unwrap_or(""));
                None
            }
            // What it is thinking, by the names it gives its thoughts. Its thoughts themselves are
            // its own.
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
                // Some agents open a call with a placeholder ("Terminal", "Edit") and name it in
                // an update; others name it at once, with what it will run.
                let named = update["title"].is_string()
                    && (kind == "tool_call_update"
                        || update["rawInput"].as_object().is_some_and(|input| !input.is_empty()));
                // A command named in an update gets its purpose a moment later: it waits for
                // that, or for the command to get going.
                let waits = kind == "tool_call_update" && call.kind == "execute" && call.purpose.is_none();
                let going = matches!(update["status"].as_str(), Some("in_progress" | "completed" | "failed"));
                if call.shown || !(going || named && !waits) {
                    return None;
                }
                call.shown = true;
                step(call)
            }
            // The agent makes its session shorter to go on: it says when it starts and how it
            // ended. What it keeps (the summary it also sends) is its own business.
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

    /// What the agent said last, in full.
    pub(super) fn message(&self) -> &str {
        self.message.trim()
    }
}

/// The opening of what an agent said, as the one sentence a session shows: its first paragraph
/// without Markdown's marks, cut after two sentences.
pub(crate) fn opening(message: &str) -> String {
    let parts = || message.split("\n\n").map(str::trim).filter(|part| !part.is_empty() && !part.starts_with("```"));
    // A heading says what the message is about; the paragraph after it says what happened.
    let Some(first) = parts().find(|part| !part.starts_with('#')).or_else(|| parts().next()) else {
        return String::new();
    };
    let plain = first.trim_start_matches(['#', '>', '-', '*', ' ']).replace("**", "").replace('`', "");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    // Two sentences: up to the second full stop that ends a word.
    let mut ends = plain
        .match_indices(['.', '!', '?'])
        .filter(|(at, _)| plain[at + 1..].chars().next().is_none_or(char::is_whitespace));
    let cut = ends.nth(1).map_or(plain.len(), |(at, _)| at + 1);
    line(&plain[..cut], SENTENCE)
}

/// What an agent asks to be allowed (`session/request_permission`), with its own choices as it
/// gave them. `nth` tells apart requests that name no tool call.
pub(super) fn request(params: &Value, nth: u32) -> Request {
    let call = &params["toolCall"];
    let choices = params["options"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(|option| {
        Some(Choice {
            id: option["optionId"].as_str()?.to_owned(),
            name: option["name"].as_str()?.to_owned(),
            kind: serde_json::from_value(option["kind"].clone()).unwrap_or(ChoiceKind::Other),
        })
    });
    // What it is for, where the agent says; what would run or change is the call's own title.
    let purpose = call["rawInput"]["description"].as_str().map(str::trim).filter(|said| !said.is_empty());
    Request {
        id: call["toolCallId"].as_str().map_or_else(|| format!("r{nth}"), str::to_owned),
        title: purpose.map_or_else(|| "It asks to be allowed this.".to_owned(), |said| line(said, SENTENCE)),
        what: call["title"].as_str().map(str::trim).filter(|title| !title.is_empty()).map(str::to_owned),
        choices: choices.collect(),
    }
}

/// The commands an agent says it takes, from an `available_commands_update`: each by its name,
/// with what it does and what goes after it.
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

/// What an agent lets its owner choose for it, from what it says of that (`configOptions`, in
/// its answer to an agent session being opened, to one of them being set, and in a
/// `config_option_update`): each thing to choose among a list, by the agent's own names. Its
/// lists may be in groups, which are read as one list. Empty if it says nothing of the kind.
pub(super) fn options(said: &Value) -> Vec<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let choice = |offered: &Value| {
        let value = offered["value"].as_str()?.to_owned();
        Some(OptionChoice { name: text(&offered["name"]), about: text(&offered["description"]), value })
    };
    let option = |declared: &Value| {
        // One thing among several: a switch is offered as two values to a client that, like
        // this one, has not said it takes switches.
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

/// What an agent predicts the person will say next, if `update` is its saying so
/// (`prompt_suggestions_update`): the first of its suggestions as text, or `None` when it
/// withdraws what it predicted before. Any other update is not about that.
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
    fn a_call_named_in_an_update_becomes_one_step() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit", "kind": "edit", "rawInput": {}, "status": "pending" });
        assert_eq!(turn.step(&open), None);
        let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "rawInput": { "file_path": "/repo/calc.py" } });
        assert_eq!(turn.step(&named).as_deref(), Some("Edit calc.py"));
        let more = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "status": "completed" });
        assert_eq!(turn.step(&more), None);
    }

    /// What Claude Code's adapter sent for one command, recorded on 2026-11-28 with the folder's
    /// path shortened: the command first, what it is for a moment later.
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
        // An agent that names the call as it opens it.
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
    fn the_last_message_is_what_was_said_after_the_last_tool() {
        let mut turn = Turn::default();
        let says =
            |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        assert_eq!(turn.shown(&says("I'll look at the tests first.")), []);
        // What it said before it reached for a tool is shown as said, before the tool's step.
        let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read cart.spec.ts", "kind": "read", "rawInput": { "path": "cart.spec.ts" } });
        assert_eq!(
            turn.shown(&read),
            [Shown::Said("I'll look at the tests first.".into()), Shown::Step("Read cart.spec.ts".into())]
        );
        // A tool reached for with nothing said first adds only its step.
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
        // Claude Code's adapter shows a title of its own and gives the tool's name beside it.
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

    /// What Claude Code's adapter sent in spike S2, shortened.
    #[test]
    fn summing_up_a_long_agent_session_is_one_step_in_plain_words() {
        let mut turn = Turn::default();
        turn.shown(
            &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Before." } }),
        );
        let begun = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress" });
        assert_eq!(turn.shown(&begun), [Shown::Said("Before.".into()), Shown::Step(SUMS_UP.into())]);
        // What it keeps is not shown, and its end adds nothing.
        let kept = json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": { "type": "text", "text": "The person asked" } });
        assert_eq!(turn.step(&kept), None);
        let done = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "completed", "summary": [{ "type": "text", "text": "The person asked" }] });
        assert_eq!(turn.step(&done), None);
        assert_eq!(turn.message(), "");
        // One heard only at its end is said as done; one that fails says why.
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
        // With nothing said about what it is for, and no call named.
        let bare = super::request(&json!({ "options": [] }), 4);
        assert_eq!((bare.id.as_str(), bare.title.as_str(), bare.what), ("r4", "It asks to be allowed this.", None));
    }
}
